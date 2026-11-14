//! Rewrites the EmbeddingGemma 2 audio encoder graph so DirectML can run it.
//!
//! Two constructs of the exported graph trip ONNX Runtime's DirectML provider (1.24), while
//! the CPU provider runs them fine:
//!
//! - `Reshape` with `allowzero = 1`: DirectML then copies the target shape verbatim and never
//!   resolves its `-1`, so the output shape check fails. No target shape here holds a literal
//!   zero, so `allowzero = 0` means the same thing.
//! - `MatMul` on rank-5 tensors: DirectML's GEMM takes at most four dimensions. The batch
//!   dimensions are folded into one before the product and restored after it.
//!
//! The graph file is small (about 200 kB); the weights stay in the external data files, which
//! ONNX Runtime still loads from the model directory. Only the protobuf wire format is parsed,
//! and every field the rewrite does not touch is copied byte for byte.

/// ONNX `TensorProto.DataType.INT64`.
const INT64: u64 = 7;
/// ONNX `AttributeProto.AttributeType.TENSOR`.
const ATTRIBUTE_TENSOR: u64 = 4;

#[derive(Debug, thiserror::Error)]
#[error("malformed ONNX protobuf: {0}")]
pub(crate) struct WireError(&'static str);

/// One protobuf field: its number, wire type, and the encoded bytes of the whole field.
struct Field<'a> {
    number: u64,
    value: Value<'a>,
    raw: &'a [u8],
}

enum Value<'a> {
    /// The value is read only by the tests; the rewrite keys on field numbers.
    #[cfg_attr(not(test), allow(dead_code))]
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(buffer: &[u8], position: &mut usize) -> Result<u64, WireError> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buffer.get(*position).ok_or(WireError("truncated varint"))?;
        *position += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(WireError("varint too long"))
}

fn fields(buffer: &[u8]) -> Result<Vec<Field<'_>>, WireError> {
    let mut fields = Vec::new();
    let mut position = 0;
    while position < buffer.len() {
        let start = position;
        let key = varint(buffer, &mut position)?;
        let value = match key & 7 {
            0 => Value::Varint(varint(buffer, &mut position)?),
            1 | 5 => {
                position += if key & 7 == 1 { 8 } else { 4 };
                Value::Fixed
            }
            2 => {
                let length = usize::try_from(varint(buffer, &mut position)?)
                    .map_err(|_| WireError("length overflow"))?;
                let end = position
                    .checked_add(length)
                    .ok_or(WireError("length overflow"))?;
                let bytes = buffer
                    .get(position..end)
                    .ok_or(WireError("truncated field"))?;
                position = end;
                Value::Bytes(bytes)
            }
            _ => return Err(WireError("unsupported wire type")),
        };
        if position > buffer.len() {
            return Err(WireError("truncated field"));
        }
        fields.push(Field {
            number: key >> 3,
            value,
            raw: &buffer[start..position],
        });
    }
    Ok(fields)
}

fn bytes_of<'a>(fields: &[Field<'a>], number: u64) -> impl Iterator<Item = &'a [u8]> {
    fields.iter().filter_map(move |field| match field.value {
        Value::Bytes(bytes) if field.number == number => Some(bytes),
        _ => None,
    })
}

fn string_of(fields: &[Field<'_>], number: u64) -> Option<String> {
    bytes_of(fields, number)
        .next()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_varint_field(out: &mut Vec<u8>, number: u64, value: u64) {
    put_varint(out, number << 3);
    put_varint(out, value);
}

fn put_bytes_field(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
    put_varint(out, (number << 3) | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// Rank of each tensor declared in the graph's inputs, outputs, and value_info.
fn ranks(graph: &[Field<'_>]) -> Result<std::collections::HashMap<String, usize>, WireError> {
    let mut ranks = std::collections::HashMap::new();
    for number in [11, 12, 13] {
        for info in bytes_of(graph, number) {
            let info = fields(info)?;
            let Some(name) = string_of(&info, 1) else {
                continue;
            };
            // ValueInfoProto.type -> TypeProto.tensor_type -> shape -> dim (repeated).
            let Some(kind) = bytes_of(&info, 2).next() else {
                continue;
            };
            let Some(tensor) = bytes_of(&fields(kind)?, 1).next() else {
                continue;
            };
            let Some(shape) = bytes_of(&fields(tensor)?, 2).next() else {
                continue;
            };
            ranks.insert(name, bytes_of(&fields(shape)?, 1).count());
        }
    }
    Ok(ranks)
}

struct NodeSpec<'a> {
    op_type: &'a str,
    inputs: Vec<String>,
    output: String,
    name: String,
    attributes: Vec<Vec<u8>>,
}

fn node(spec: NodeSpec<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    for input in &spec.inputs {
        put_bytes_field(&mut out, 1, input.as_bytes());
    }
    put_bytes_field(&mut out, 2, spec.output.as_bytes());
    put_bytes_field(&mut out, 3, spec.name.as_bytes());
    put_bytes_field(&mut out, 4, spec.op_type.as_bytes());
    for attribute in &spec.attributes {
        put_bytes_field(&mut out, 5, attribute);
    }
    out
}

fn int_attribute(name: &str, value: i64) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes_field(&mut out, 1, name.as_bytes());
    put_varint_field(&mut out, 3, value as u64);
    put_varint_field(&mut out, 20, 2); // INT
    out
}

/// A `Constant` node holding a one-dimensional int64 tensor.
fn int64_constant(output: &str, values: &[i64]) -> Vec<u8> {
    let mut tensor = Vec::new();
    put_varint_field(&mut tensor, 1, values.len() as u64); // dims
    put_varint_field(&mut tensor, 2, INT64); // data_type
    let raw = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    put_bytes_field(&mut tensor, 9, &raw); // raw_data
    let mut attribute = Vec::new();
    put_bytes_field(&mut attribute, 1, b"value");
    put_bytes_field(&mut attribute, 5, &tensor); // t
    put_varint_field(&mut attribute, 20, ATTRIBUTE_TENSOR);
    node(NodeSpec {
        op_type: "Constant",
        inputs: Vec::new(),
        output: output.to_owned(),
        name: output.to_owned(),
        attributes: vec![attribute],
    })
}

/// Nodes computing `MatMul(a, b) -> y` for rank-5 operands with rank-4 products.
fn folded_matmul(a: &str, b: &str, y: &str) -> Vec<Vec<u8>> {
    let p = |suffix: &str| format!("{y}__dml_{suffix}");
    let op = |op_type: &'static str, inputs: &[String], output: String| {
        node(NodeSpec {
            op_type,
            inputs: inputs.to_vec(),
            name: output.clone(),
            output,
            attributes: Vec::new(),
        })
    };
    let concat = |inputs: &[String], output: String| {
        node(NodeSpec {
            op_type: "Concat",
            inputs: inputs.to_vec(),
            name: output.clone(),
            output,
            attributes: vec![int_attribute("axis", 0)],
        })
    };
    let (a, b) = (a.to_owned(), b.to_owned());
    vec![
        int64_constant(&p("minus_one"), &[-1]),
        int64_constant(&p("last_three"), &[-3]),
        int64_constant(&p("end"), &[i64::MAX]),
        int64_constant(&p("zero"), &[0]),
        op("Shape", std::slice::from_ref(&a), p("shape_a")),
        op("Shape", std::slice::from_ref(&b), p("shape_b")),
        op(
            "Slice",
            &[p("shape_a"), p("last_three"), p("end")],
            p("tail_a"),
        ),
        op(
            "Slice",
            &[p("shape_b"), p("last_three"), p("end")],
            p("tail_b"),
        ),
        concat(&[p("minus_one"), p("tail_a")], p("folded_shape_a")),
        concat(&[p("minus_one"), p("tail_b")], p("folded_shape_b")),
        op("Reshape", &[a, p("folded_shape_a")], p("folded_a")),
        op("Reshape", &[b, p("folded_shape_b")], p("folded_b")),
        op("MatMul", &[p("folded_a"), p("folded_b")], p("product")),
        op(
            "Slice",
            &[p("shape_a"), p("zero"), p("minus_one")],
            p("lead_a"),
        ),
        op(
            "Slice",
            &[p("shape_b"), p("minus_one"), p("end")],
            p("last_b"),
        ),
        concat(&[p("lead_a"), p("last_b")], p("shape_y")),
        op("Reshape", &[p("product"), p("shape_y")], y.to_owned()),
    ]
}

/// The node with `allowzero` set to 0 on a `Reshape`.
fn without_allowzero(node: &[Field<'_>]) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    for field in node {
        match field.value {
            Value::Bytes(attribute) if field.number == 5 => {
                let attribute = fields(attribute)?;
                if string_of(&attribute, 1).as_deref() == Some("allowzero") {
                    let mut rewritten = Vec::new();
                    for part in &attribute {
                        match part.value {
                            Value::Varint(_) if part.number == 3 => {
                                put_varint_field(&mut rewritten, 3, 0)
                            }
                            _ => rewritten.extend_from_slice(part.raw),
                        }
                    }
                    put_bytes_field(&mut out, 5, &rewritten);
                } else {
                    out.extend_from_slice(field.raw);
                }
            }
            _ => out.extend_from_slice(field.raw),
        }
    }
    Ok(out)
}

fn rewrite_graph(graph: &[u8]) -> Result<(Vec<u8>, Rewrites), WireError> {
    let graph = fields(graph)?;
    let ranks = ranks(&graph)?;
    let rank = |name: &str| ranks.get(name).copied().unwrap_or(0);
    let mut rewrites = Rewrites::default();
    let mut out = Vec::new();
    for field in &graph {
        let Value::Bytes(bytes) = field.value else {
            out.extend_from_slice(field.raw);
            continue;
        };
        if field.number != 1 {
            out.extend_from_slice(field.raw);
            continue;
        }
        let node = fields(bytes)?;
        let op_type = string_of(&node, 4).unwrap_or_default();
        let domain = string_of(&node, 7).unwrap_or_default();
        let inputs = bytes_of(&node, 1)
            .map(|input| String::from_utf8_lossy(input).into_owned())
            .collect::<Vec<_>>();
        let outputs = bytes_of(&node, 2)
            .map(|output| String::from_utf8_lossy(output).into_owned())
            .collect::<Vec<_>>();
        let standard = domain.is_empty() || domain == "ai.onnx";
        if standard && op_type == "Reshape" {
            let rewritten = without_allowzero(&node)?;
            if rewritten != bytes {
                rewrites.reshapes += 1;
            }
            put_bytes_field(&mut out, 1, &rewritten);
        } else if standard
            && op_type == "MatMul"
            && inputs.len() == 2
            && outputs.len() == 1
            && rank(&inputs[0]) == 5
            && rank(&inputs[1]) == 5
        {
            for replacement in folded_matmul(&inputs[0], &inputs[1], &outputs[0]) {
                put_bytes_field(&mut out, 1, &replacement);
            }
            rewrites.matmuls += 1;
        } else {
            out.extend_from_slice(field.raw);
        }
    }
    Ok((out, rewrites))
}

/// How many nodes a rewrite changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rewrites {
    pub(crate) reshapes: usize,
    pub(crate) matmuls: usize,
}

/// The serialized `ModelProto` with its graph rewritten for DirectML.
pub(crate) fn rewrite_model(model: &[u8]) -> Result<(Vec<u8>, Rewrites), WireError> {
    let mut out = Vec::with_capacity(model.len() + 64 * 1024);
    let mut rewrites = Rewrites::default();
    for field in fields(model)? {
        match field.value {
            Value::Bytes(graph) if field.number == 7 => {
                let (graph, counted) = rewrite_graph(graph)?;
                rewrites = counted;
                put_bytes_field(&mut out, 7, &graph);
            }
            _ => out.extend_from_slice(field.raw),
        }
    }
    Ok((out, rewrites))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_info(name: &str, rank: usize) -> Vec<u8> {
        let mut shape = Vec::new();
        for _ in 0..rank {
            let mut dim = Vec::new();
            put_varint_field(&mut dim, 1, 2);
            put_bytes_field(&mut shape, 1, &dim);
        }
        let mut tensor = Vec::new();
        put_varint_field(&mut tensor, 1, 1);
        put_bytes_field(&mut tensor, 2, &shape);
        let mut kind = Vec::new();
        put_bytes_field(&mut kind, 1, &tensor);
        let mut info = Vec::new();
        put_bytes_field(&mut info, 1, name.as_bytes());
        put_bytes_field(&mut info, 2, &kind);
        info
    }

    fn model(nodes: &[Vec<u8>], infos: &[Vec<u8>]) -> Vec<u8> {
        let mut graph = Vec::new();
        for node in nodes {
            put_bytes_field(&mut graph, 1, node);
        }
        put_bytes_field(&mut graph, 2, b"graph");
        for info in infos {
            put_bytes_field(&mut graph, 13, info);
        }
        let mut model = Vec::new();
        put_varint_field(&mut model, 1, 10); // ir_version
        put_bytes_field(&mut model, 7, &graph);
        put_bytes_field(&mut model, 2, b"producer"); // after the graph, kept in place
        model
    }

    fn plain(
        op_type: &'static str,
        inputs: &[&str],
        output: &str,
        attributes: Vec<Vec<u8>>,
    ) -> Vec<u8> {
        node(NodeSpec {
            op_type,
            inputs: inputs.iter().map(|input| (*input).to_owned()).collect(),
            output: output.to_owned(),
            name: output.to_owned(),
            attributes,
        })
    }

    /// (op_type, inputs, output, allowzero) of every node in the model's graph.
    fn nodes(model: &[u8]) -> Vec<(String, Vec<String>, String, Option<u64>)> {
        let top = fields(model).unwrap();
        let graph = fields(bytes_of(&top, 7).next().unwrap()).unwrap();
        bytes_of(&graph, 1)
            .map(|node| {
                let node = fields(node).unwrap();
                let allowzero = bytes_of(&node, 5).find_map(|attribute| {
                    let attribute = fields(attribute).unwrap();
                    (string_of(&attribute, 1).as_deref() == Some("allowzero")).then(|| {
                        attribute
                            .iter()
                            .find_map(|part| match part.value {
                                Value::Varint(value) if part.number == 3 => Some(value),
                                _ => None,
                            })
                            .unwrap()
                    })
                });
                (
                    string_of(&node, 4).unwrap(),
                    bytes_of(&node, 1)
                        .map(|i| String::from_utf8_lossy(i).into_owned())
                        .collect(),
                    string_of(&node, 2).unwrap(),
                    allowzero,
                )
            })
            .collect()
    }

    #[test]
    fn reshape_allowzero_is_cleared_and_rank5_matmul_folded() {
        let original = model(
            &[
                plain(
                    "Reshape",
                    &["x", "shape"],
                    "r",
                    vec![int_attribute("allowzero", 1)],
                ),
                plain("MatMul", &["a", "b"], "y", Vec::new()),
                plain("MatMul", &["c", "d"], "z", Vec::new()),
            ],
            &[
                value_info("a", 5),
                value_info("b", 5),
                value_info("c", 3),
                value_info("d", 2),
            ],
        );
        let (rewritten, rewrites) = rewrite_model(&original).unwrap();
        assert_eq!(
            rewrites,
            Rewrites {
                reshapes: 1,
                matmuls: 1
            }
        );
        let nodes = nodes(&rewritten);
        assert_eq!(nodes[0].0, "Reshape");
        assert_eq!(nodes[0].3, Some(0));
        // The rank-5 product runs on folded operands and its result keeps the name `y`.
        let matmuls = nodes
            .iter()
            .filter(|node| node.0 == "MatMul")
            .collect::<Vec<_>>();
        assert_eq!(matmuls.len(), 2);
        assert_eq!(matmuls[0].1, ["y__dml_folded_a", "y__dml_folded_b"]);
        assert_eq!(matmuls[1].1, ["c", "d"]);
        let producer = nodes.iter().position(|node| node.2 == "y").unwrap();
        assert_eq!(nodes[producer].0, "Reshape");
        assert!(producer < nodes.iter().position(|node| node.2 == "z").unwrap());
        // Fields outside the graph survive untouched.
        let top = fields(&rewritten).unwrap();
        assert!(matches!(top[0].value, Value::Varint(10)));
        assert_eq!(string_of(&top, 2).as_deref(), Some("producer"));
    }

    #[test]
    fn graph_without_targets_is_unchanged() {
        let original = model(
            &[plain(
                "Reshape",
                &["x", "shape"],
                "r",
                vec![int_attribute("allowzero", 0)],
            )],
            &[value_info("x", 4)],
        );
        let (rewritten, rewrites) = rewrite_model(&original).unwrap();
        assert_eq!(rewrites, Rewrites::default());
        assert_eq!(rewritten, original);
    }

    #[test]
    fn truncated_input_is_an_error() {
        let original = model(&[plain("Relu", &["x"], "y", Vec::new())], &[]);
        assert!(rewrite_model(&original[..original.len() - 3]).is_err());
    }
}
