//! Keep Fourier audio embeddings on GPU; download only their valid prefix length.

use anyhow::{Context, ensure};
use onnx_rs::ast::*;
use std::{io::Write, path::Path};

pub fn prepare(dir: &Path) -> anyhow::Result<()> {
	let output = dir.join("encoder.q8-features-v1.onnx");
	if output.is_file() {
		return Ok(());
	}
	let bytes = std::fs::read(dir.join("encoder.q8.onnx"))?;
	let converted = convert(&bytes)?;
	let mut file = tempfile::Builder::new()
		.prefix(".poibox-features-")
		.tempfile_in(dir)?;
	file.write_all(&converted)?;
	file.as_file().sync_all()?;
	file.persist(output)?;
	Ok(())
}

fn convert(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
	let mut model = onnx_rs::parse(bytes)?;
	let opset = model
		.opset_import
		.iter()
		.find(|op| op.domain.is_empty())
		.context("encoder opset missing")?
		.version;
	ensure!(opset >= 13, "encoder requires ONNX opset 13+");
	let graph = model.graph.as_mut().context("encoder graph missing")?;
	ensure!(
		graph.input.len() == 2 && graph.output.len() == 1,
		"unexpected encoder interface"
	);
	let features = graph.output[0].name;
	graph.initializer.extend([
		TensorProto::from_f32("poibox_features/epsilon", vec![], vec![1e-6]),
		TensorProto::from_i64("poibox_features/hidden_axis", vec![1], vec![2]),
		TensorProto::from_i64("poibox_features/token_axis", vec![], vec![1]),
		TensorProto::from_i64("poibox_features/one", vec![], vec![1]),
	]);
	let node = |name, op_type, input| Node {
		name,
		op_type,
		input,
		output: vec![name],
		..Default::default()
	};
	graph.node.extend([
		node("poibox_features/absolute", OpType::Abs, vec![features]),
		node(
			"poibox_features/nonzero",
			OpType::Greater,
			vec!["poibox_features/absolute", "poibox_features/epsilon"],
		),
		Node {
			attribute: vec![Attribute {
				name: "to",
				r#type: AttributeType::Int,
				i: DataType::Float as i64,
				..Default::default()
			}],
			..node(
				"poibox_features/present",
				OpType::Cast,
				vec!["poibox_features/nonzero"],
			)
		},
		Node {
			attribute: {
				let mut attributes = vec![Attribute {
					name: "keepdims",
					r#type: AttributeType::Int,
					i: 0,
					..Default::default()
				}];
				if opset < 18 {
					attributes.push(Attribute {
						name: "axes",
						r#type: AttributeType::Ints,
						ints: vec![2],
						..Default::default()
					});
				}
				attributes
			},
			..node(
				"poibox_features/rows",
				OpType::ReduceMax,
				if opset >= 18 {
					vec!["poibox_features/present", "poibox_features/hidden_axis"]
				} else {
					vec!["poibox_features/present"]
				},
			)
		},
		node("poibox_features/shape", OpType::Shape, vec![features]),
		node(
			"poibox_features/count",
			OpType::Gather,
			vec!["poibox_features/shape", "poibox_features/token_axis"],
		),
		node(
			"poibox_features/end",
			OpType::Add,
			vec!["poibox_features/count", "poibox_features/one"],
		),
		node(
			"poibox_features/indices",
			OpType::Range,
			vec![
				"poibox_features/one",
				"poibox_features/end",
				"poibox_features/one",
			],
		),
		Node {
			attribute: vec![Attribute {
				name: "to",
				r#type: AttributeType::Int,
				i: DataType::Float as i64,
				..Default::default()
			}],
			..node(
				"poibox_features/positions",
				OpType::Cast,
				vec!["poibox_features/indices"],
			)
		},
		node(
			"poibox_features/valid_positions",
			OpType::Mul,
			vec!["poibox_features/rows", "poibox_features/positions"],
		),
		Node {
			attribute: vec![Attribute {
				name: "keepdims",
				r#type: AttributeType::Int,
				i: 0,
				..Default::default()
			}],
			..node(
				"poibox_features/valid_length",
				OpType::ReduceMax,
				vec!["poibox_features/valid_positions"],
			)
		},
	]);
	graph.output.push(ValueInfo {
		name: "poibox_features/valid_length",
		r#type: Some(TypeProto {
			value: Some(TypeValue::Tensor(TensorTypeProto {
				elem_type: DataType::Float,
				shape: Some(TensorShape { dim: vec![] }),
			})),
			..Default::default()
		}),
		..Default::default()
	});
	model.metadata_props.push(StringStringEntry {
		key: "poibox_gpu_features",
		value: "1",
	});
	Ok(onnx_rs::encode(&model))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn preserves_embeddings_and_adds_only_a_scalar_length_output() {
		let mut model = Model {
			opset_import: vec![OperatorSetId {
				domain: "",
				version: 18,
			}],
			graph: Some(Graph {
				input: vec![
					ValueInfo {
						name: "conv",
						..Default::default()
					},
					ValueInfo {
						name: "mask",
						..Default::default()
					},
				],
				output: vec![ValueInfo {
					name: "embeddings",
					..Default::default()
				}],
				..Default::default()
			}),
			..Default::default()
		};
		for version in [17, 18] {
			model.opset_import[0].version = version;
			let bytes = convert(&onnx_rs::encode(&model)).unwrap();
			let converted = onnx_rs::parse(&bytes).unwrap();
			let graph = converted.graph.unwrap();
			assert_eq!(graph.output[0].name, "embeddings");
			assert_eq!(graph.output[1].name, "poibox_features/valid_length");
			assert_eq!(graph.node[0].input, ["embeddings"]);
			assert!(
				converted
					.metadata_props
					.iter()
					.any(|p| p.key == "poibox_gpu_features")
			);
			assert!(convert(&bytes).is_err());
			let rows = graph
				.node
				.iter()
				.find(|node| node.name == "poibox_features/rows")
				.unwrap();
			assert_eq!(rows.input.len(), if version >= 18 { 2 } else { 1 });
			assert_eq!(
				rows.attribute.iter().any(|a| a.name == "axes"),
				version < 18
			);
		}
		// Native trimming ignores NaNs and keeps through the last row above epsilon.
		for (rows, expected) in [
			(vec![[0., 0.], [0., 0.]], 0),
			(vec![[1., 0.], [0., 0.]], 1),
			(vec![[f32::NAN, 0.], [0., 2.], [0., 0.]], 2),
		] {
			let length = rows
				.iter()
				.enumerate()
				.filter(|(_, row)| row.iter().any(|v| f32::abs(*v) > 1e-6))
				.map(|(i, _)| i + 1)
				.max()
				.unwrap_or(0);
			assert_eq!(length, expected);
		}
	}
}
