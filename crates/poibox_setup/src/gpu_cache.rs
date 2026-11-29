//! Fourier's fixed KV cache stays on the GPU between decoder iterations.

use std::{io::Write, path::Path};

use anyhow::{Context, ensure};
use onnx_rs::ast::*;

/// Prepares a versioned decoder graph that shares the existing Q8 weight sidecar.
pub fn prepare(dir: &Path) -> anyhow::Result<()> {
	let output = dir.join("decoder.q8-cache-v2.onnx");
	if output.is_file() {
		return Ok(());
	}
	let bytes = std::fs::read(dir.join("decoder.q8.onnx"))?;
	let converted = convert(&bytes)?;
	let mut file = tempfile::Builder::new()
		.prefix(".poibox-kv-")
		.tempfile_in(dir)?;
	file.write_all(&converted)?;
	file.as_file().sync_all()?;
	file.persist(output)?;
	Ok(())
}

fn convert(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
	let mut model = onnx_rs::parse(bytes)?;
	ensure!(
		model
			.opset_import
			.iter()
			.any(|op| op.domain.is_empty() && op.version >= 13),
		"decoder requires ONNX opset 13+"
	);
	let graph = model.graph.as_mut().context("decoder graph missing")?;
	ensure!(
		graph.input.len() > 4
			&& (graph.input.len() - 4).is_multiple_of(2)
			&& graph.output.len() == graph.input.len() - 3,
		"unexpected decoder cache interface"
	);
	ensure!(
		graph.input[3].name == "cache_position",
		"decoder cache positions missing"
	);
	ensure!(
		!graph
			.node
			.iter()
			.any(|node| node.name.starts_with("poibox_kv/")),
		"decoder cache already converted"
	);
	let head = graph
		.node
		.iter()
		.position(|node| {
			node.name.starts_with("/lm_head/") && node.op_type == OpType::Custom("MatMulNBits")
		})
		.context("decoder vocabulary projection missing")?;
	ensure!(
		!graph.node[head].input.is_empty(),
		"projection input missing"
	);
	let hidden = graph.node[head].input[0];
	graph.initializer.extend([
		TensorProto::from_i64("poibox_logits/start", vec![1], vec![-1]),
		TensorProto::from_i64("poibox_logits/end", vec![1], vec![i64::MAX]),
		TensorProto::from_i64("poibox_logits/axis", vec![1], vec![1]),
	]);
	graph.node[head].input[0] = "poibox_logits/last_hidden";
	graph.node.insert(
		head,
		Node {
			name: "poibox_logits/last_hidden",
			op_type: OpType::Slice,
			input: vec![
				hidden,
				"poibox_logits/start",
				"poibox_logits/end",
				"poibox_logits/axis",
			],
			output: vec!["poibox_logits/last_hidden"],
			..Default::default()
		},
	);
	if let Some(TypeProto {
		value: Some(TypeValue::Tensor(tensor)),
		..
	}) = &mut graph.output[0].r#type
	{
		let shape = tensor.shape.as_mut().context("logits shape missing")?;
		ensure!(shape.dim.len() == 3, "logits must have rank three");
		shape.dim[1].value = Dimension::Value(1);
	}
	let names: Vec<_> = (0..graph.output.len() - 1)
		.map(|i| {
			[
				format!("poibox_kv/updates_{i}"),
				format!("poibox_kv/cache_{i}"),
			]
		})
		.collect();
	graph
		.initializer
		.push(TensorProto::from_i64("poibox_kv/axis0", vec![1], vec![0]));
	graph
		.initializer
		.push(TensorProto::from_i64("poibox_kv/axis1", vec![1], vec![1]));
	graph.node.extend([
		Node {
			name: "poibox_kv/zeros",
			op_type: OpType::Sub,
			input: vec!["cache_position", "cache_position"],
			output: vec!["poibox_kv/zeros"],
			..Default::default()
		},
		Node {
			name: "poibox_kv/batches",
			op_type: OpType::Unsqueeze,
			input: vec!["poibox_kv/zeros", "poibox_kv/axis1"],
			output: vec!["poibox_kv/batches"],
			..Default::default()
		},
		Node {
			name: "poibox_kv/positions",
			op_type: OpType::Unsqueeze,
			input: vec!["cache_position", "poibox_kv/axis1"],
			output: vec!["poibox_kv/positions"],
			..Default::default()
		},
		Node {
			name: "poibox_kv/indices",
			op_type: OpType::Concat,
			input: vec!["poibox_kv/batches", "poibox_kv/positions"],
			output: vec!["poibox_kv/indices"],
			attribute: vec![Attribute {
				name: "axis",
				r#type: AttributeType::Int,
				i: 1,
				..Default::default()
			}],
			..Default::default()
		},
	]);
	for (i, names) in names.iter().enumerate() {
		let past = &graph.input[i + 4];
		let TypeValue::Tensor(tensor) = past
			.r#type
			.as_ref()
			.and_then(|t| t.value.as_ref())
			.context("cache type missing")?
		else {
			anyhow::bail!("cache must be a tensor");
		};
		let shape = tensor.shape.as_ref().context("cache shape missing")?;
		ensure!(
			shape.dim.len() == 4
				&& matches!(
					shape.dim[0].value,
					Dimension::Value(1) | Dimension::Param(_)
				),
			"decoder requires a single-utterance cache"
		);
		let delta = graph.output[i + 1].name;
		graph.node.extend([
			Node {
				name: &names[0],
				op_type: OpType::Squeeze,
				input: vec![delta, "poibox_kv/axis0"],
				output: vec![&names[0]],
				..Default::default()
			},
			Node {
				name: &names[1],
				op_type: OpType::ScatterND,
				input: vec![past.name, "poibox_kv/indices", &names[0]],
				output: vec![&names[1]],
				..Default::default()
			},
		]);
		graph.output[i + 1].name = &names[1];
		graph.output[i + 1].r#type = past.r#type.clone();
	}
	model.metadata_props.push(StringStringEntry {
		key: "poibox_full_kv_cache",
		value: "1",
	});
	Ok(onnx_rs::encode(&model))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn cache_updates_keep_fixed_shapes_and_leave_weights_external() {
		let tensor_type = TypeProto {
			value: Some(TypeValue::Tensor(TensorTypeProto {
				elem_type: DataType::Float,
				shape: Some(TensorShape {
					dim: [1, 512, 2, 8]
						.into_iter()
						.map(|value| TensorShapeDimension {
							value: Dimension::Value(value),
							..Default::default()
						})
						.collect(),
				}),
			})),
			..Default::default()
		};
		let model = Model {
			opset_import: vec![OperatorSetId {
				domain: "",
				version: 18,
			}],
			graph: Some(Graph {
				node: vec![Node {
					name: "/lm_head/MatMul",
					domain: "com.microsoft",
					op_type: OpType::Custom("MatMulNBits"),
					input: vec!["hidden", "weights"],
					output: vec!["logits"],
					..Default::default()
				}],
				input: ["ids", "audio", "mask", "cache_position", "key", "value"]
					.into_iter()
					.map(|name| ValueInfo {
						name,
						r#type: Some(tensor_type.clone()),
						..Default::default()
					})
					.collect(),
				output: ["logits", "key_delta", "value_delta"]
					.into_iter()
					.map(|name| ValueInfo {
						name,
						..Default::default()
					})
					.collect(),
				initializer: vec![
					TensorProto::from_raw("weights", vec![1], DataType::Float, &[])
						.with_data_location(DataLocation::External)
						.with_external_data(vec![StringStringEntry {
							key: "location",
							value: "decoder.q8.onnx.data",
						}]),
				],
				..Default::default()
			}),
			..Default::default()
		};
		let bytes = convert(&onnx_rs::encode(&model)).unwrap();
		let converted = onnx_rs::parse(&bytes).unwrap();
		let graph = converted.graph.unwrap();
		assert_eq!(graph.output[0].name, "logits");
		let head = graph
			.node
			.iter()
			.position(|node| node.name == "/lm_head/MatMul")
			.unwrap();
		assert_eq!(graph.node[head].input[0], "poibox_logits/last_hidden");
		assert_eq!(graph.node[head - 1].op_type, OpType::Slice);
		assert_eq!(graph.node[head - 1].input[0], "hidden");
		assert_eq!(graph.output[1].r#type, Some(tensor_type.clone()));
		assert_eq!(graph.output[2].r#type, Some(tensor_type));
		assert_eq!(
			graph.initializer[0].external_data(),
			model.graph.as_ref().unwrap().initializer[0].external_data()
		);
		assert_eq!(
			graph
				.node
				.iter()
				.filter(|node| node.op_type == OpType::ScatterND)
				.count(),
			2
		);
		assert!(
			converted
				.metadata_props
				.iter()
				.any(|entry| entry.key == "poibox_full_kv_cache" && entry.value == "1")
		);
		assert!(convert(&bytes).is_err());
	}
}
