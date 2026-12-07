//! Renders a `hirsel_core_layout::show::Show` program into JSON alongside
//! `Show::render`'s Hirsel literal text.
use hirsel_core_layout::show::{Memory, Node, Show};
use hirsel_core_layout::{Scalar, case_of};
use serde_json::{Map, Value, json};

const MAX_DEPTH: usize = 128;

pub(crate) fn render_json(show: &Show, base: u64, memory: &impl Memory) -> Value {
    node_json(show, show.root, base.wrapping_add(show.offset), memory, 0)
}

fn read_word(memory: &impl Memory, at: u64) -> u64 {
    let mut bytes = [0u8; 8];
    memory.read(at, &mut bytes);
    u64::from_le_bytes(bytes)
}

fn scalar_json(scalar: Scalar, at: u64, memory: &impl Memory) -> Value {
    let mut bytes = [0u8; 8];
    let size = scalar.size() as usize;
    memory.read(at, &mut bytes[..size]);
    match scalar {
        Scalar::Bool => Value::Bool(bytes[0] != 0),
        Scalar::U8 => json!(bytes[0]),
        Scalar::U16 => json!(u16::from_le_bytes(bytes[..2].try_into().unwrap())),
        Scalar::U32 => json!(u32::from_le_bytes(bytes[..4].try_into().unwrap())),
        Scalar::U64 => json!(u64::from_le_bytes(bytes)),
        Scalar::I8 => json!(bytes[0] as i8),
        Scalar::I16 => json!(i16::from_le_bytes(bytes[..2].try_into().unwrap())),
        Scalar::I32 => json!(i32::from_le_bytes(bytes[..4].try_into().unwrap())),
        Scalar::I64 => json!(i64::from_le_bytes(bytes)),
        Scalar::F32 => {
            let v = f32::from_le_bytes(bytes[..4].try_into().unwrap());
            serde_json::Number::from_f64(f64::from(v)).map_or(Value::Null, Value::Number)
        }
        Scalar::F64 => {
            let v = f64::from_le_bytes(bytes);
            serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number)
        }
        Scalar::Char => {
            let c = char::from_u32(u32::from_le_bytes(bytes[..4].try_into().unwrap()))
                .unwrap_or('\u{FFFD}');
            Value::String(c.to_string())
        }
    }
}

fn node_json(show: &Show, id: u32, at: u64, memory: &impl Memory, depth: usize) -> Value {
    if depth >= MAX_DEPTH {
        return Value::String("<depth>".into());
    }
    match &show.nodes[id as usize] {
        Node::Text(text) => Value::String(text.clone()),
        Node::Scalar(s) => scalar_json(*s, at, memory),
        Node::Str => {
            let len = read_word(memory, at + 8) as usize;
            let mut bytes = vec![0u8; len];
            if len != 0 {
                memory.read(read_word(memory, at), &mut bytes);
            }
            Value::String(String::from_utf8_lossy(&bytes).into_owned())
        }
        Node::Located => {
            let blob = read_word(memory, at);
            let start = blob + read_word(memory, at + 8);
            let width = read_word(memory, blob + 8) as usize;
            let mut len = [0u8; 8];
            memory.read(start, &mut len[..width]);
            let len = u64::from_le_bytes(len) as usize;
            let mut bytes = vec![0u8; len];
            if len != 0 {
                memory.read(start + width as u64, &mut bytes);
            }
            Value::String(String::from_utf8_lossy(&bytes).into_owned())
        }
        Node::List { element, stride } => {
            let data = read_word(memory, at);
            let len = read_word(memory, at + 8);
            let mut out = Vec::with_capacity(len.min(65536) as usize);
            for i in 0..len {
                out.push(node_json(
                    show,
                    *element,
                    data + i * *stride,
                    memory,
                    depth + 1,
                ));
            }
            Value::Array(out)
        }
        Node::Array {
            element,
            stride,
            count,
        } => {
            let mut out = Vec::with_capacity((*count).min(65536) as usize);
            for i in 0..*count {
                out.push(node_json(
                    show,
                    *element,
                    at + i * *stride,
                    memory,
                    depth + 1,
                ));
            }
            Value::Array(out)
        }
        Node::Boxed(inner) => node_json(show, *inner, read_word(memory, at), memory, depth + 1),
        Node::Record { name, parts } => {
            if parts.is_empty() {
                return if name.is_empty() {
                    Value::Null
                } else {
                    Value::Object(Map::new())
                };
            }
            if parts.iter().all(|part| part.label.is_some()) {
                let mut map = Map::new();
                for part in parts {
                    let key = part.label.clone().unwrap_or_default();
                    let val = node_json(show, part.node, at + part.offset, memory, depth + 1);
                    map.insert(key, val);
                }
                Value::Object(map)
            } else {
                Value::Array(
                    parts
                        .iter()
                        .map(|part| node_json(show, part.node, at + part.offset, memory, depth + 1))
                        .collect(),
                )
            }
        }
        Node::Variant { tag, cases } => {
            let index = match tag {
                None => 0,
                Some(tag) => {
                    let mut raw = [0u8; 8];
                    let size = tag.width as usize;
                    memory.read(at + tag.offset, &mut raw[..size]);
                    let raw = u64::from_le_bytes(raw);
                    case_of(tag, raw)
                }
            };
            let Some(case) = cases.get(index as usize) else {
                return Value::String("<variant>".into());
            };
            if case.parts.is_empty() {
                return Value::String(case.name.clone());
            }
            let payload = if case.parts.iter().all(|part| part.label.is_some()) {
                let mut map = Map::new();
                for part in &case.parts {
                    let key = part.label.clone().unwrap_or_default();
                    let val = node_json(show, part.node, at + part.offset, memory, depth + 1);
                    map.insert(key, val);
                }
                Value::Object(map)
            } else if case.parts.len() == 1 {
                let part = &case.parts[0];
                node_json(show, part.node, at + part.offset, memory, depth + 1)
            } else {
                Value::Array(
                    case.parts
                        .iter()
                        .map(|part| node_json(show, part.node, at + part.offset, memory, depth + 1))
                        .collect(),
                )
            };
            let mut obj = Map::new();
            obj.insert(case.name.clone(), payload);
            Value::Object(obj)
        }
    }
}
