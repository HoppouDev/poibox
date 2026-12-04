//! Weight-only INT8 MatMulNBits: WebGPU cannot accelerate the CPU INT8 exports.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, ensure};
use half::f16;
use onnx_rs::ast::*;

const BLOCK: usize = 32;

pub(super) fn write(input: &Path, output: &Path, external_weights: bool) -> anyhow::Result<()> {
	let bytes = std::fs::read(input).with_context(|| format!("reading {}", input.display()))?;
	let model = onnx_rs::parse(&bytes)?;
	let mut external = HashMap::new();
	for tensor in &model.graph.context("ONNX graph missing")?.initializer {
		if tensor.data_location() != DataLocation::External {
			continue;
		}
		let name =
			external_entry(tensor, "location").context("external weight location missing")?;
		ensure!(
			Path::new(name).components().count() == 1
				&& matches!(
					Path::new(name).components().next(),
					Some(std::path::Component::Normal(_))
				),
			"external weights must be beside the model"
		);
		if !external.contains_key(name) {
			let parent = input
				.parent()
				.context("model directory missing")?
				.canonicalize()?;
			let path = parent.join(name).canonicalize()?;
			ensure!(
				path.parent() == Some(parent.as_path()),
				"external weight path escapes model directory"
			);
			external.insert(name.to_owned(), std::fs::read(path)?);
		}
	}
	let data_name = format!(
		"{}.data",
		output
			.file_name()
			.context("output filename missing")?
			.to_string_lossy()
	);
	let data_path = output.with_file_name(&data_name);
	let data_partial = data_path.with_added_extension("partial");
	let mut data = if external_weights {
		Some(std::fs::File::create(&data_partial)?)
	} else {
		None
	};
	let quantized = convert(
		&bytes,
		&external,
		data.as_mut().map(|file| (data_name.as_str(), file)),
	)
	.with_context(|| format!("quantizing {}", input.display()))?;
	if data.is_some() {
		drop(data);
		std::fs::rename(data_partial, data_path)?;
	}
	let partial = output.with_extension("onnx.partial");
	std::fs::write(&partial, quantized)?;
	std::fs::rename(partial, output)?;
	Ok(())
}

struct Weight {
	name: String,
	scale_name: String,
	data: Vec<u8>,
	scales: Vec<u8>,
	type_: DataType,
	k: usize,
	n: usize,
}

fn external_entry<'a>(tensor: &TensorProto<'a>, key: &str) -> Option<&'a str> {
	tensor
		.external_data()
		.iter()
		.find(|e| e.key == key)
		.map(|e| e.value)
}

fn convert(
	bytes: &[u8],
	external: &HashMap<String, Vec<u8>>,
	mut sidecar: Option<(&str, &mut std::fs::File)>,
) -> anyhow::Result<Vec<u8>> {
	let mut model = onnx_rs::parse(bytes)?;
	let graph = model.graph.as_mut().context("ONNX graph missing")?;
	for tensor in &mut graph.initializer {
		if tensor.data_location() != DataLocation::External {
			continue;
		}
		let location =
			external_entry(tensor, "location").context("external weight location missing")?;
		let data = external
			.get(location)
			.context("external weight file missing")?;
		let offset = external_entry(tensor, "offset")
			.unwrap_or("0")
			.parse::<usize>()?;
		ensure!(offset <= data.len(), "external weight offset exceeds file");
		let length = external_entry(tensor, "length")
			.map(str::parse::<usize>)
			.transpose()?
			.unwrap_or(data.len() - offset);
		let end = offset
			.checked_add(length)
			.context("external weight range overflow")?;
		let raw = data
			.get(offset..end)
			.context("external weight range exceeds file")?;
		*tensor = TensorProto::from_raw(
			tensor.name(),
			tensor.dims().to_vec(),
			tensor.data_type(),
			raw,
		);
	}
	let mut dynamic = dynamic_weights(graph)?;
	let tensors: HashMap<_, _> = graph.initializer.iter().map(|t| (t.name(), t)).collect();
	let aliases: HashMap<_, _> = graph
		.node
		.iter()
		.filter(|n| n.op_type == OpType::Identity && n.input.len() == 1 && n.output.len() == 1)
		.map(|n| (n.output[0], n.input[0]))
		.collect();
	let mut weights = Vec::new();
	let mut cache = HashMap::new();
	let mut replacements = Vec::new();
	for (position, node) in graph.node.iter().enumerate() {
		if let Some((weight, input)) = dynamic.remove(&position) {
			let index =
				if let Some(index) = weights.iter().position(|w: &Weight| w.name == weight.name) {
					index
				} else {
					let index = weights.len();
					weights.push(weight);
					index
				};
			replacements.push(Some((index, input)));
			continue;
		}
		let eligible = node.domain.is_empty()
			&& match node.op_type {
				OpType::MatMul => true,
				OpType::Gemm => node.attribute.iter().all(|a| match a.name {
					"transA" => a.i == 0,
					"transB" => a.i == 0 || a.i == 1,
					"alpha" | "beta" => a.f == 1.0,
					_ => false,
				}),
				_ => false,
			};
		let mut name = node.input.get(1).copied().unwrap_or("");
		for _ in 0..=aliases.len() {
			let Some(&source) = aliases.get(name) else {
				break;
			};
			name = source;
		}
		let tensor = tensors.get(name).filter(|t| {
			eligible
				&& t.dims().len() == 2
				&& matches!(t.data_type(), DataType::Float | DataType::Float16)
		});
		let Some(tensor) = tensor else {
			replacements.push(None);
			continue;
		};
		let transposed = node.op_type == OpType::Gemm
			&& node
				.attribute
				.iter()
				.any(|a| a.name == "transB" && a.i == 1);
		let index = if let Some(&index) = cache.get(&(name, transposed)) {
			index
		} else {
			let weight = pack(tensor, transposed)?;
			ensure!(
				!tensors.contains_key(weight.name.as_str())
					&& !tensors.contains_key(weight.scale_name.as_str()),
				"quantized tensor name collision"
			);
			let index = weights.len();
			weights.push(weight);
			cache.insert((name, transposed), index);
			index
		};
		replacements.push(Some((index, node.input[0])));
	}
	for (node, replacement) in graph.node.iter_mut().zip(replacements) {
		let Some((index, input)) = replacement else {
			continue;
		};
		let weight = &weights[index];
		let mut inputs = vec![input, &weight.name, &weight.scale_name];
		if node.op_type == OpType::Gemm && node.input.len() > 2 && !node.input[2].is_empty() {
			inputs.extend(["", "", node.input[2]]);
		}
		node.input = inputs;
		node.op_type = OpType::Custom("MatMulNBits");
		node.domain = "com.microsoft";
		node.attribute = [
			("K", weight.k as i64),
			("N", weight.n as i64),
			("bits", 8),
			("block_size", BLOCK as i64),
			("accuracy_level", 0),
		]
		.into_iter()
		.map(|(name, i)| Attribute {
			name,
			i,
			r#type: AttributeType::Int,
			..Default::default()
		})
		.collect();
	}
	// Prune unused aliases and dynamic quantization chains before their weights.
	loop {
		let mut used = HashSet::new();
		used_inputs(graph, &mut used);
		let previous = graph.node.len();
		graph.node.retain(|n| {
			!matches!(
				n.op_type,
				OpType::Identity
					| OpType::DynamicQuantizeLinear
					| OpType::MatMulInteger
					| OpType::Cast
					| OpType::Mul
			) || n.output.iter().any(|o| used.contains(o))
		});
		if graph.node.len() == previous {
			break;
		}
	}
	let mut used = HashSet::new();
	used_inputs(graph, &mut used);
	graph.initializer.retain(|t| used.contains(t.name()));
	for w in &weights {
		let blocks = w.k.div_ceil(BLOCK) as i64;
		graph.initializer.push(TensorProto::from_raw(
			&w.name,
			vec![w.n as i64, blocks, BLOCK as i64],
			DataType::Uint8,
			&w.data,
		));
		graph.initializer.push(TensorProto::from_raw(
			&w.scale_name,
			vec![w.n as i64, blocks],
			w.type_,
			&w.scales,
		));
	}
	if !weights.is_empty()
		&& !model
			.opset_import
			.iter()
			.any(|o| o.domain == "com.microsoft")
	{
		model.opset_import.push(OperatorSetId {
			domain: "com.microsoft",
			version: 1,
		});
	}
	ensure!(
		!graph.node.iter().any(|n| matches!(
			n.op_type,
			OpType::MatMulInteger | OpType::DynamicQuantizeLinear
		)),
		"unconverted CPU-only INT8 operators"
	);
	// Fourier's decoder exceeds protobuf's 2 GB limit when Q8 weights are embedded.
	let mut ranges = Vec::new();
	if let Some((_, file)) = sidecar.as_mut() {
		let mut offset = 0_u64;
		for tensor in &graph.initializer {
			if let Some(raw) = tensor.as_raw().filter(|raw| raw.len() >= 1_048_576) {
				file.write_all(raw)?;
				ranges.push((tensor.name(), offset.to_string(), raw.len().to_string()));
				offset += raw.len() as u64;
			}
		}
	}
	if let Some((name, _)) = sidecar {
		for tensor in &mut graph.initializer {
			if let Some((_, offset, length)) =
				ranges.iter().find(|(key, _, _)| *key == tensor.name())
			{
				*tensor = TensorProto::from_raw(
					tensor.name(),
					tensor.dims().to_vec(),
					tensor.data_type(),
					&[],
				)
				.with_data_location(DataLocation::External)
				.with_external_data(vec![
					StringStringEntry {
						key: "location",
						value: name,
					},
					StringStringEntry {
						key: "offset",
						value: offset,
					},
					StringStringEntry {
						key: "length",
						value: length,
					},
				]);
			}
		}
	}
	Ok(onnx_rs::encode(&model))
}

/// Remove ORT's dynamic activation quantization and repack its constant INT8 weights.
fn dynamic_weights<'a>(graph: &Graph<'a>) -> anyhow::Result<HashMap<usize, (Weight, &'a str)>> {
	let producers: HashMap<_, _> = graph
		.node
		.iter()
		.enumerate()
		.flat_map(|(i, n)| n.output.iter().map(move |o| (*o, i)))
		.collect();
	let tensors: HashMap<_, _> = graph.initializer.iter().map(|t| (t.name(), t)).collect();
	let mut consumers: HashMap<_, Vec<usize>> = HashMap::new();
	for (i, node) in graph.node.iter().enumerate() {
		for input in &node.input {
			consumers.entry(*input).or_default().push(i);
		}
	}
	let sole_consumer = |output| -> anyhow::Result<usize> {
		let nodes = consumers
			.get(output)
			.context("quantized output has no consumer")?;
		ensure!(
			nodes.len() == 1,
			"quantized intermediate has multiple consumers"
		);
		ensure!(
			!graph.output.iter().any(|v| v.name == output),
			"quantized intermediate is a graph output"
		);
		Ok(nodes[0])
	};
	let mut result = HashMap::new();
	for node in &graph.node {
		if node.op_type != OpType::MatMulInteger {
			continue;
		}
		ensure!(
			node.domain.is_empty() && node.input.len() == 4 && node.output.len() == 1,
			"unsupported MatMulInteger layout"
		);
		let activation = &graph.node[*producers
			.get(node.input[0])
			.context("dynamic activation missing")?];
		ensure!(
			activation.op_type == OpType::DynamicQuantizeLinear
				&& activation.input.len() == 1
				&& activation.output.len() == 3
				&& activation.output[0] == node.input[0]
				&& activation.output[2] == node.input[2],
			"unsupported activation quantization"
		);
		let cast = &graph.node[sole_consumer(node.output[0])?];
		ensure!(
			cast.op_type == OpType::Cast
				&& cast.output.len() == 1
				&& cast.attribute.iter().any(|a| a.name == "to" && a.i == 1),
			"expected FLOAT cast after MatMulInteger"
		);
		let final_index = sole_consumer(cast.output[0])?;
		let final_node = &graph.node[final_index];
		ensure!(
			final_node.op_type == OpType::Mul && final_node.input.len() == 2,
			"expected output scale multiplication"
		);
		let scale_name = final_node
			.input
			.iter()
			.find(|&&i| i != cast.output[0])
			.context("output scale missing")?;
		let scale_node = &graph.node[*producers
			.get(scale_name)
			.context("combined scales missing")?];
		ensure!(
			scale_node.op_type == OpType::Mul
				&& scale_node.input.len() == 2
				&& scale_node.input.contains(&activation.output[1]),
			"unsupported scale multiplication"
		);
		let weight_scale = scale_node
			.input
			.iter()
			.find(|&&i| i != activation.output[1])
			.context("weight scale missing")?;
		let tensor = tensors
			.get(node.input[1])
			.context("constant INT8 weight missing")?;
		let scale = tensors
			.get(weight_scale)
			.context("constant weight scale missing")?;
		let zero = tensors
			.get(node.input[3])
			.context("constant weight zero point missing")?;
		ensure!(
			tensor.dims().len() == 2,
			"quantized MatMul weight must be a matrix"
		);
		let columns = usize::try_from(tensor.dims()[1])?;
		let values = dequantize(tensor, scale, zero, columns)?;
		let weight = pack(
			&TensorProto::from_f32(tensor.name(), tensor.dims().to_vec(), values),
			false,
		)?;
		ensure!(
			result
				.insert(final_index, (weight, activation.input[0]))
				.is_none(),
			"shared quantized output"
		);
	}
	Ok(result)
}

fn quantized_values(tensor: &TensorProto<'_>) -> anyhow::Result<Vec<i16>> {
	ensure!(
		matches!(tensor.data_type(), DataType::Int8 | DataType::Uint8),
		"expected 8-bit quantized tensor"
	);
	let signed = tensor.data_type() == DataType::Int8;
	if let Some(raw) = tensor.as_raw() {
		return Ok(raw
			.iter()
			.map(|&v| if signed { v as i8 as i16 } else { v as i16 })
			.collect());
	}
	let values = tensor.as_i32().context("missing quantized data")?;
	values
		.iter()
		.map(|&v| {
			ensure!(
				if signed {
					(-128..=127).contains(&v)
				} else {
					(0..=255).contains(&v)
				},
				"invalid quantized value"
			);
			Ok(v as i16)
		})
		.collect()
}

fn dequantize(
	tensor: &TensorProto<'_>,
	scale: &TensorProto<'_>,
	zero: &TensorProto<'_>,
	columns: usize,
) -> anyhow::Result<Vec<f32>> {
	let values = quantized_values(tensor)?;
	let scales = scale.as_f32().context("missing FP32 quantization scales")?;
	let zeros = quantized_values(zero)?;
	let count = tensor
		.dims()
		.iter()
		.try_fold(1_usize, |total, &dim| {
			total.checked_mul(usize::try_from(dim).ok()?)
		})
		.context("quantized dimensions overflow")?;
	ensure!(
		columns > 0
			&& values.len() == count
			&& (scales.len() == 1 || scales.len() == columns)
			&& (zeros.len() == 1 || zeros.len() == columns)
			&& scales.iter().all(|s| s.is_finite() && *s > 0.0),
		"invalid quantized weights/scales"
	);
	Ok(values
		.into_iter()
		.enumerate()
		.map(|(i, q)| {
			(q - zeros[if zeros.len() == 1 { 0 } else { i % columns }]) as f32
				* scales[if scales.len() == 1 { 0 } else { i % columns }]
		})
		.collect())
}

fn used_inputs<'a>(graph: &Graph<'a>, used: &mut HashSet<&'a str>) {
	used.extend(graph.input.iter().chain(&graph.output).map(|v| v.name));
	for node in &graph.node {
		used.extend(node.input.iter().copied());
		for attribute in &node.attribute {
			for child in attribute.g.iter().map(|g| &**g).chain(&attribute.graphs) {
				used_inputs(child, used);
			}
		}
	}
}

fn pack(tensor: &TensorProto<'_>, transposed: bool) -> anyhow::Result<Weight> {
	let rows = usize::try_from(tensor.dims()[0])?;
	let cols = usize::try_from(tensor.dims()[1])?;
	let count = rows
		.checked_mul(cols)
		.context("weight dimensions overflow")?;
	ensure!(count > 0, "empty weight matrix");
	let values = if tensor.data_type() == DataType::Float {
		tensor
			.as_f32()
			.context("missing FP32 weights")?
			.into_owned()
	} else {
		let raw = tensor.as_raw().context("missing FP16 weights")?;
		let (halves, remainder) = raw.as_chunks::<2>();
		ensure!(remainder.is_empty(), "truncated FP16 weights");
		halves
			.iter()
			.map(|b| f16::from_le_bytes(*b).to_f32())
			.collect()
	};
	ensure!(
		values.len() == count && values.iter().all(|v| v.is_finite()),
		"invalid weights in {}",
		tensor.name()
	);
	let (k, n) = if transposed {
		(cols, rows)
	} else {
		(rows, cols)
	};
	let blocks = k.div_ceil(BLOCK);
	let mut data = vec![128; n * blocks * BLOCK];
	let mut scales = Vec::new();
	let at = |column: usize, row: usize| {
		values[if transposed {
			column * k + row
		} else {
			row * n + column
		}]
	};
	for column in 0..n {
		for block in 0..blocks {
			let start = block * BLOCK;
			let end = (start + BLOCK).min(k);
			let maximum = (start..end)
				.map(|r| at(column, r).abs())
				.fold(0.0, f32::max);
			let mut scale = (maximum / 127.0).max(f32::MIN_POSITIVE);
			if tensor.data_type() == DataType::Float16 {
				let half = f16::from_f32(scale.max(f16::MIN_POSITIVE.to_f32()));
				scales.extend(half.to_le_bytes());
				scale = half.to_f32();
			} else {
				scales.extend(scale.to_le_bytes());
			}
			for row in start..end {
				data[(column * blocks + block) * BLOCK + row - start] =
					((at(column, row) / scale).round().clamp(-127.0, 127.0) as i16 + 128) as u8;
			}
		}
	}
	let name = format!(
		"{}.poibox_q8{}",
		tensor.name(),
		if transposed { "_T" } else { "" }
	);
	Ok(Weight {
		scale_name: format!("{name}.scales"),
		name,
		data,
		scales,
		type_: tensor.data_type(),
		k,
		n,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn converts_dynamic_int8_with_shared_activations_and_per_channel_zero_points() {
		for signed in [false, true] {
			let raw = if signed {
				vec![255, 0, 1, 2, 3, 4]
			} else {
				vec![9, 20, 31, 12, 23, 34]
			};
			let zero = if signed {
				vec![0, 1, 2]
			} else {
				vec![10, 21, 32]
			};
			let dtype = if signed {
				DataType::Int8
			} else {
				DataType::Uint8
			};
			let mut graph = Graph {
				node: vec![Node {
					op_type: OpType::DynamicQuantizeLinear,
					input: vec!["X"],
					output: vec!["Xq", "Xs", "Xz"],
					..Default::default()
				}],
				initializer: vec![
					TensorProto::from_raw("W", vec![2, 3], dtype, &raw),
					TensorProto::from_f32("Ws", vec![3], vec![0.5, 1.0, 2.0]),
					TensorProto::from_raw("Wz", vec![3], dtype, &zero),
				],
				output: vec![
					ValueInfo {
						name: "Y",
						..Default::default()
					},
					ValueInfo {
						name: "Z",
						..Default::default()
					},
				],
				..Default::default()
			};
			assert_eq!(
				dequantize(
					&graph.initializer[0],
					&graph.initializer[1],
					&graph.initializer[2],
					3
				)
				.unwrap(),
				vec![-0.5, -1.0, -2.0, 1.0, 2.0, 4.0]
			);
			for (integer, cast, scale, output) in [("Yi", "Yf", "Ys", "Y"), ("Zi", "Zf", "Zs", "Z")]
			{
				graph.node.extend([
					Node {
						op_type: OpType::MatMulInteger,
						input: vec!["Xq", "W", "Xz", "Wz"],
						output: vec![integer],
						..Default::default()
					},
					Node {
						op_type: OpType::Cast,
						input: vec![integer],
						output: vec![cast],
						attribute: vec![Attribute {
							name: "to",
							i: 1,
							r#type: AttributeType::Int,
							..Default::default()
						}],
						..Default::default()
					},
					Node {
						op_type: OpType::Mul,
						input: vec!["Xs", "Ws"],
						output: vec![scale],
						..Default::default()
					},
					Node {
						op_type: OpType::Mul,
						input: vec![cast, scale],
						output: vec![output],
						..Default::default()
					},
				]);
			}
			let mut model = Model {
				graph: Some(graph),
				..Default::default()
			};
			let bytes = convert(&onnx_rs::encode(&model), &HashMap::new(), None).unwrap();
			let graph = onnx_rs::parse(&bytes).unwrap().graph.unwrap();
			assert_eq!(graph.node.len(), 2);
			assert!(
				graph
					.node
					.iter()
					.all(|n| n.op_type.as_str() == "MatMulNBits" && n.input[0] == "X")
			);
			assert_eq!(
				graph.initializer.len(),
				2,
				"shared matrix must be packed once"
			);
			let data = graph.initializer[0].as_raw().unwrap();
			let scales = graph.initializer[1].as_f32().unwrap();
			for (column, expected) in [[-0.5, 1.0], [-1.0, 2.0], [-2.0, 4.0]].iter().enumerate() {
				for (row, expected) in expected.iter().enumerate() {
					let value = (data[column * BLOCK + row] as f32 - 128.0) * scales[column];
					assert!((value - expected).abs() <= scales[column] * 0.501);
				}
			}
			model.graph.as_mut().unwrap().node[2].attribute[0].i = 10;
			assert!(
				convert(&onnx_rs::encode(&model), &HashMap::new(), None).is_err(),
				"unsupported cast must fail"
			);
		}
	}

	#[test]
	fn writes_large_q8_weights_to_checked_external_ranges() {
		let dir = std::env::temp_dir().join(format!("poibox-q8-sidecar-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let input = dir.join("input.onnx");
		let output = dir.join("output.onnx");
		let model = Model {
			graph: Some(Graph {
				node: vec![Node {
					op_type: OpType::MatMul,
					input: vec!["X", "W"],
					output: vec!["Y"],
					..Default::default()
				}],
				initializer: vec![TensorProto::from_f32(
					"W",
					vec![1024, 1024],
					vec![1.0; 1024 * 1024],
				)],
				output: vec![ValueInfo {
					name: "Y",
					..Default::default()
				}],
				..Default::default()
			}),
			..Default::default()
		};
		std::fs::write(&input, onnx_rs::encode(&model)).unwrap();
		write(&input, &output, true).unwrap();
		let bytes = std::fs::read(&output).unwrap();
		assert!(bytes.len() < 1_048_576);
		let graph = onnx_rs::parse(&bytes).unwrap().graph.unwrap();
		let tensor = &graph.initializer[0];
		assert_eq!(tensor.data_location(), DataLocation::External);
		assert_eq!(external_entry(tensor, "location"), Some("output.onnx.data"));
		let data = std::fs::read(output.with_added_extension("data")).unwrap();
		assert_eq!(
			external_entry(tensor, "length")
				.unwrap()
				.parse::<usize>()
				.unwrap(),
			data.len()
		);
		assert_eq!(data.len(), 1024 * 1024);
		std::fs::remove_dir_all(dir).unwrap();
	}

	#[test]
	fn quantizes_external_weights_and_embeds_retained_tensors() {
		let external_tensor = |name, dims, offset, length| {
			TensorProto::from_raw(name, dims, DataType::Float, &[])
				.with_data_location(DataLocation::External)
				.with_external_data(vec![
					StringStringEntry {
						key: "location",
						value: "encoder.weights",
					},
					StringStringEntry {
						key: "offset",
						value: offset,
					},
					StringStringEntry {
						key: "length",
						value: length,
					},
				])
		};
		let model = Model {
			graph: Some(Graph {
				node: vec![
					Node {
						op_type: OpType::MatMul,
						input: vec!["X", "W"],
						output: vec!["Y"],
						..Default::default()
					},
					Node {
						op_type: OpType::Add,
						input: vec!["Y", "bias"],
						output: vec!["Z"],
						..Default::default()
					},
				],
				initializer: vec![
					external_tensor("W", vec![2, 2], "4", "16"),
					external_tensor("bias", vec![1], "20", "4"),
				],
				..Default::default()
			}),
			..Default::default()
		};
		let bytes = onnx_rs::encode(&model);
		let data = [0.0_f32, -1.0, 0.0, 1.0, 2.0, 3.0]
			.into_iter()
			.flat_map(f32::to_le_bytes)
			.collect();
		let mut external = HashMap::from([("encoder.weights".into(), data)]);
		let converted = convert(&bytes, &external, None).unwrap();
		let graph = onnx_rs::parse(&converted).unwrap().graph.unwrap();
		assert_eq!(graph.node[0].op_type.as_str(), "MatMulNBits");
		assert!(
			graph
				.initializer
				.iter()
				.all(|t| t.data_location() != DataLocation::External)
		);
		assert_eq!(
			graph
				.initializer
				.iter()
				.find(|t| t.name() == "bias")
				.unwrap()
				.as_f32()
				.unwrap()
				.as_ref(),
			&[3.0]
		);
		external.get_mut("encoder.weights").unwrap().truncate(12);
		assert!(convert(&bytes, &external, None).is_err());
		assert!(convert(&bytes, &HashMap::new(), None).is_err());

		let directory = std::env::temp_dir().join(format!(
			"poibox-external-{}-{}",
			std::process::id(),
			std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH)
				.unwrap()
				.as_nanos()
		));
		std::fs::create_dir_all(&directory).unwrap();
		let input = directory.join("encoder.onnx");
		let output = directory.join("encoder.q8.onnx");
		std::fs::write(&input, &bytes).unwrap();
		std::fs::write(
			directory.join("encoder.weights"),
			&external["encoder.weights"],
		)
		.unwrap();
		std::fs::write(&output, b"previous output").unwrap();
		assert!(write(&input, &output, false).is_err());
		assert_eq!(std::fs::read(&output).unwrap(), b"previous output");
		let bad =
			external_tensor("W", vec![1], "0", "4").with_external_data(vec![StringStringEntry {
				key: "location",
				value: "../outside.weights",
			}]);
		let bad_model = Model {
			graph: Some(Graph {
				initializer: vec![bad],
				..Default::default()
			}),
			..Default::default()
		};
		std::fs::write(&input, onnx_rs::encode(&bad_model)).unwrap();
		assert!(
			write(&input, &output, false)
				.unwrap_err()
				.to_string()
				.contains("beside the model")
		);
		std::fs::remove_dir_all(directory).unwrap();
	}

	#[test]
	fn packs_fp32_and_fp16_with_padding_and_zero_blocks() {
		let values = vec![-1.0, 0.0, 0.5, 0.0, 1.0, 0.0];
		let full = TensorProto::from_f32("W", vec![3, 2], values.clone());
		let half_bytes: Vec<_> = values
			.iter()
			.flat_map(|v| f16::from_f32(*v).to_le_bytes())
			.collect();
		let half = TensorProto::from_raw("W", vec![3, 2], DataType::Float16, &half_bytes);
		for tensor in [full, half] {
			let w = pack(&tensor, false).unwrap();
			assert_eq!((w.k, w.n), (3, 2));
			assert_eq!(w.data.len(), 64);
			assert_eq!(&w.data[..3], &[1, 192, 255]);
			assert!(w.data[3..].iter().all(|v| *v == 128));
		}
		assert!(
			pack(
				&TensorProto::from_f32("bad", vec![1, 1], vec![f32::NAN]),
				false
			)
			.is_err()
		);
	}

	#[test]
	fn reconstructs_multiple_blocks_in_both_matrix_layouts() {
		for transposed in [false, true] {
			let (k, n) = (35, 3);
			let values: Vec<_> = (0..k * n).map(|i| (i as f32 - 40.0) / 13.0).collect();
			let dims = if transposed {
				vec![n as i64, k as i64]
			} else {
				vec![k as i64, n as i64]
			};
			let w = pack(
				&TensorProto::from_f32("W", dims, values.clone()),
				transposed,
			)
			.unwrap();
			for column in 0..n {
				for row in 0..k {
					let block = column * 2 + row / BLOCK;
					let scale =
						f32::from_le_bytes(w.scales[block * 4..block * 4 + 4].try_into().unwrap());
					let value = (w.data[block * BLOCK + row % BLOCK] as f32 - 128.0) * scale;
					let original = values[if transposed {
						column * k + row
					} else {
						row * n + column
					}];
					assert!((value - original).abs() <= scale * 0.501);
				}
			}
		}
	}

	#[test]
	fn retains_weights_captured_by_nested_graphs() {
		let model = Model {
			graph: Some(Graph {
				node: vec![Node {
					op_type: OpType::If,
					attribute: vec![Attribute {
						name: "then_branch",
						r#type: AttributeType::Graph,
						g: Some(Box::new(Graph {
							node: vec![Node {
								op_type: OpType::Identity,
								input: vec!["W"],
								output: vec!["Y"],
								..Default::default()
							}],
							..Default::default()
						})),
						..Default::default()
					}],
					..Default::default()
				}],
				initializer: vec![TensorProto::from_f32("W", vec![1, 1], vec![1.0])],
				..Default::default()
			}),
			..Default::default()
		};
		let bytes = convert(&onnx_rs::encode(&model), &HashMap::new(), None).unwrap();
		let result = onnx_rs::parse(&bytes).unwrap();
		assert_eq!(result.graph.unwrap().initializer[0].name(), "W");
	}

	#[test]
	fn converts_shared_aliases_and_transposed_gemm_preserving_bias_and_metadata() {
		let graph = Graph {
			node: vec![
				Node {
					op_type: OpType::Identity,
					input: vec!["W"],
					output: vec!["alias"],
					..Default::default()
				},
				Node {
					op_type: OpType::MatMul,
					input: vec!["X", "alias"],
					output: vec!["Y"],
					..Default::default()
				},
				Node {
					op_type: OpType::Gemm,
					input: vec!["X", "W", "bias"],
					output: vec!["Z"],
					attribute: vec![Attribute {
						name: "transB",
						i: 1,
						r#type: AttributeType::Int,
						..Default::default()
					}],
					..Default::default()
				},
			],
			initializer: vec![
				TensorProto::from_f32("W", vec![2, 3], vec![-1.0, 0.0, 1.0, 2.0, 0.0, -2.0]),
				TensorProto::from_f32("bias", vec![2], vec![0.1, 0.2]),
			],
			..Default::default()
		};
		let model = Model {
			ir_version: 8,
			graph: Some(graph),
			metadata_props: vec![StringStringEntry {
				key: "voice",
				value: "kokoro",
			}],
			..Default::default()
		};
		let bytes = convert(&onnx_rs::encode(&model), &HashMap::new(), None).unwrap();
		let result = onnx_rs::parse(&bytes).unwrap();
		assert_eq!(result.metadata_props, model.metadata_props);
		let graph = result.graph.unwrap();
		assert_eq!(graph.node.len(), 2);
		assert!(
			graph
				.node
				.iter()
				.all(|n| n.op_type.as_str() == "MatMulNBits")
		);
		assert_eq!(graph.node[1].input[5], "bias");
		assert!(!graph.initializer.iter().any(|t| t.name() == "W"));
		let transposed = graph
			.initializer
			.iter()
			.find(|t| t.name() == "W.poibox_q8_T")
			.unwrap();
		assert_eq!(transposed.dims(), &[2, 1, 32]);
		assert_eq!(&transposed.as_raw().unwrap()[..3], &[1, 128, 255]);
	}
}
