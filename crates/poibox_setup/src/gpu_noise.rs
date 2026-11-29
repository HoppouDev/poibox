//! RandomNormalLike needs a shape, never the GPU activation's values.

use std::{io::Write, path::Path};

use anyhow::{Context, ensure};
use onnx_rs::ast::*;

pub fn prepare(dir: &Path) -> anyhow::Result<()> {
	let output = dir.join("model.q8-noise-v1.onnx");
	if output.is_file() {
		return Ok(());
	}
	let bytes = std::fs::read(dir.join("model.q8.onnx"))?;
	let converted = convert(&bytes)?;
	let mut file = tempfile::Builder::new()
		.prefix(".poibox-noise-")
		.tempfile_in(dir)?;
	file.write_all(&converted)?;
	file.as_file().sync_all()?;
	file.persist(output)?;
	Ok(())
}

fn convert(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
	let mut model = onnx_rs::parse(bytes)?;
	let graph = model.graph.as_mut().context("Kokoro graph missing")?;
	let count = graph
		.node
		.iter()
		.filter(|node| node.op_type == OpType::RandomNormalLike)
		.count();
	ensure!(count > 0 && count <= 8, "unexpected Kokoro noise nodes");
	ensure!(
		!graph
			.node
			.iter()
			.any(|node| node.name.starts_with("poibox_noise/")),
		"noise graph already prepared"
	);
	let names: Vec<_> = (0..count)
		.map(|i| {
			[
				format!("poibox_noise/shape_{i}"),
				format!("poibox_noise/template_{i}"),
			]
		})
		.collect();
	let mut nodes = Vec::new();
	let mut index = 0;
	for mut node in std::mem::take(&mut graph.node) {
		if node.op_type == OpType::RandomNormalLike {
			ensure!(node.input.len() == 1, "unexpected noise input");
			ensure!(
				node.attribute
					.iter()
					.all(|a| a.name != "dtype" || a.i == DataType::Float as i64),
				"noise must use float32"
			);
			let [shape, template] = &names[index];
			nodes.push(Node {
				name: shape,
				op_type: OpType::Shape,
				input: vec![node.input[0]],
				output: vec![shape],
				..Default::default()
			});
			nodes.push(Node {
				name: template,
				op_type: OpType::ConstantOfShape,
				input: vec![shape],
				output: vec![template],
				..Default::default()
			});
			node.input[0] = template;
			index += 1;
		}
		nodes.push(node);
	}
	graph.node = nodes;
	Ok(onnx_rs::encode(&model))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn random_nodes_keep_attributes_and_receive_shape_templates() {
		let model = Model {
			graph: Some(Graph {
				node: vec![Node {
					name: "noise",
					op_type: OpType::RandomNormalLike,
					input: vec!["activation"],
					output: vec!["noise"],
					attribute: vec![Attribute {
						name: "seed",
						r#type: AttributeType::Float,
						f: 12.,
						..Default::default()
					}],
					..Default::default()
				}],
				..Default::default()
			}),
			..Default::default()
		};
		let bytes = convert(&onnx_rs::encode(&model)).unwrap();
		let output = onnx_rs::parse(&bytes).unwrap().graph.unwrap();
		assert_eq!(output.node.len(), 3);
		assert_eq!(output.node[0].input, ["activation"]);
		assert_eq!(output.node[0].op_type, OpType::Shape);
		assert_eq!(output.node[1].op_type, OpType::ConstantOfShape);
		assert_eq!(output.node[2].input, ["poibox_noise/template_0"]);
		assert_eq!(output.node[2].attribute[0].f, 12.);
		assert!(convert(&bytes).is_err());
	}
}
