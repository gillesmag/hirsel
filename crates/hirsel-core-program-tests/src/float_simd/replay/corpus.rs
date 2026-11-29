use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write as _};

#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub width: usize,
    pub lanes: usize,
}

impl Shape {
    pub(super) fn packet(self, kind: char) -> String {
        format!("Simd[{kind}{}, {}]", self.width, self.lanes)
    }

    pub(super) fn pack_words(self, words: &[u64]) -> Vec<u64> {
        match self.width {
            32 => words.chunks_exact(2).map(|w| w[0] | w[1] << 32).collect(),
            64 => words.to_vec(),
            _ => unreachable!(),
        }
    }
}

pub(super) struct Row<'a> {
    pub shape: Shape,
    pub op: &'a str,
    pub args: Vec<Vec<u64>>,
    pub want: Vec<u64>,
    integer: Option<&'a str>,
    index: Option<u64>,
    indices: Vec<u64>,
    pub error: Option<&'a str>,
}

impl<'a> Row<'a> {
    pub(super) fn read(shape: Shape, value: &'a Value) -> Self {
        let words = |array: &Value| {
            array
                .as_array()
                .unwrap()
                .iter()
                .map(|word| u64::from_str_radix(word.as_str().unwrap(), 16).unwrap())
                .collect()
        };
        Self {
            shape,
            op: value["op"].as_str().unwrap(),
            args: value["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(words)
                .collect(),
            want: words(&value["want"]),
            integer: value["integer"].as_str(),
            index: value["index"].as_u64(),
            indices: value["indices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|index| index.as_u64().unwrap())
                .collect(),
            error: value["error"].as_str(),
        }
    }

    pub(super) fn result_shape(&self) -> Shape {
        let Shape { width, lanes } = self.shape;
        match self.op {
            "widen" | "narrow" => Shape {
                width: 96 - width,
                lanes,
            },
            "widen_low" | "widen_high" => Shape {
                width: 64,
                lanes: lanes / 2,
            },
            "narrow_pair" => Shape {
                width: 32,
                lanes: lanes * 2,
            },
            _ => self.shape,
        }
    }

    pub(super) fn integer_width(&self) -> usize {
        self.integer.unwrap()[1..].parse().unwrap()
    }

    pub(super) fn name(&self, integer_packet: bool) -> String {
        let mut name = self.op.to_owned();
        if let Some(integer) = self.integer {
            write!(name, "_{integer}").unwrap();
        }
        if integer_packet {
            name.push_str("_packet");
        }
        for index in self.index.iter().chain(&self.indices) {
            write!(name, "_{index}").unwrap();
        }
        format!("replay_{name}")
    }

    pub(super) fn wrapper(&self, name: &str, integer_packet: bool, native: bool) -> String {
        let Shape { width, lanes } = self.shape;
        let mut params = Vec::new();
        let mut body = String::new();
        let mut operands = Vec::new();
        for (i, words) in self.args.iter().enumerate() {
            let arg = format!("arg_{i}");
            operands.push(arg.clone());
            let kind = match self.op {
                "from_int" => self.integer.unwrap().to_owned(),
                "from_bits" | "bitmask" => format!("u{width}"),
                "select" if i == 0 => format!("u{width}"),
                _ => format!("f{width}"),
            };
            let mut values = Vec::new();
            for j in 0..words.len() {
                let param = format!("raw_{i}_{j}");
                let value = match kind.as_bytes()[0] {
                    b'f' => {
                        params.push((param.clone(), format!("u{width}")));
                        format!("float.from_bits{width}({param})")
                    }
                    b'i' => {
                        params.push((param.clone(), format!("u{}", self.integer_width())));
                        format!("int.truncate({param})")
                    }
                    _ => {
                        params.push((param.clone(), kind.clone()));
                        param
                    }
                };
                values.push(value);
            }
            let values = values.join(", ");
            if self.op == "splat" {
                writeln!(body, "    let {arg}: {kind} = {values}").unwrap();
            } else if self.op == "from" || (self.op == "from_int" && !integer_packet) {
                writeln!(body, "    let {arg}: Inline[{kind}, {lanes}] = [{values}]").unwrap();
            } else {
                writeln!(
                    body,
                    "    let {arg}: Simd[{kind}, {lanes}] = simd.from([{values}])"
                )
                .unwrap();
            }
        }
        if let Some(index) = self.index {
            operands.push(index.to_string());
        }
        if !self.indices.is_empty() {
            let indices = self.indices.iter().map(u64::to_string).collect::<Vec<_>>();
            operands.push(format!("[{}]", indices.join(", ")));
        }
        let expr = if self.op == "mul_then_add" {
            "simd.add(simd.mul(arg_0, arg_1), arg_2)".to_owned()
        } else {
            format!("simd.{}({})", self.op, operands.join(", "))
        };
        let return_type = match self.op {
            "to_int" => {
                let integer = self.integer.unwrap();
                let iw = self.integer_width();
                writeln!(
                    body,
                    "    let converted: Result[Inline[{integer}, {lanes}], FloatError] = {expr}"
                )
                .unwrap();
                writeln!(
                    body,
                    "    match take converted {{\n        Ok(values) => {{"
                )
                .unwrap();
                let mut words = vec!["0u64".to_owned()];
                for i in 0..lanes {
                    writeln!(
                        body,
                        "            let word_{i}: u{iw} = int.truncate(values[{i}])"
                    )
                    .unwrap();
                    words.push(format!("int.widen(word_{i})"));
                }
                writeln!(body, "            [{}]\n        }},", words.join(", ")).unwrap();
                writeln!(body, "        Error(NaN) => [1u64; {}],", lanes + 1).unwrap();
                writeln!(
                    body,
                    "        Error(OutOfRange) => [2u64; {}],\n    }}",
                    lanes + 1
                )
                .unwrap();
                format!("Inline[u64, {}]", lanes + 1)
            }
            "dot" | "sum" | "reduce_min" | "reduce_max" | "extract" => {
                writeln!(body, "    float.to_bits{width}({expr})").unwrap();
                format!("u{width}")
            }
            "bitmask" => {
                writeln!(body, "    {expr}").unwrap();
                "u64".to_owned()
            }
            "to_bits" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "is_nan" | "is_finite" => {
                writeln!(body, "    {expr}").unwrap();
                self.shape.packet('u')
            }
            _ => {
                let result = self.result_shape();
                writeln!(body, "    let result: {} = {expr}", result.packet('f')).unwrap();
                writeln!(body, "    simd.to_bits(result)").unwrap();
                result.packet('u')
            }
        };
        let declarations = params
            .iter()
            .map(|(param, kind)| format!("{param}: {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut source = format!("fn {name}({declarations}) -> {return_type} {{\n{body}}}\n");
        if native {
            writeln!(
                source,
                "fn native_{name}(args: Inline[u64, 24]) -> Inline[u64, 9] {{"
            )
            .unwrap();
            let mut arguments = Vec::new();
            for (index, (param, kind)) in params.iter().enumerate() {
                let value = if kind == "u64" {
                    format!("args[{index}]")
                } else {
                    format!("int.truncate(args[{index}])")
                };
                writeln!(source, "    let {param}: {kind} = {value}").unwrap();
                arguments.push(param.clone());
            }
            writeln!(source, "    let result = {name}({})", arguments.join(", ")).unwrap();
            let mut words = if self.op == "to_int" {
                (0..=lanes)
                    .map(|i| format!("result[{i}]"))
                    .collect::<Vec<_>>()
            } else if return_type.starts_with("Simd") {
                packet_words(&mut source, self.result_shape())
            } else if return_type == "u64" {
                vec!["result".into()]
            } else {
                vec!["int.widen(result)".into()]
            };
            words.resize(9, "0u64".into());
            writeln!(source, "    [{}]\n}}", words.join(", ")).unwrap();
        }
        source
    }
}

pub(super) const SHAPES: [(&str, Shape); 4] = [
    (
        "f32x4",
        Shape {
            width: 32,
            lanes: 4,
        },
    ),
    (
        "f32x8",
        Shape {
            width: 32,
            lanes: 8,
        },
    ),
    (
        "f64x2",
        Shape {
            width: 64,
            lanes: 2,
        },
    ),
    (
        "f64x4",
        Shape {
            width: 64,
            lanes: 4,
        },
    ),
];

pub(super) struct Replay<'a> {
    pub source: String,
    pub cases: Vec<(usize, String, Row<'a>)>,
}

pub(super) fn replay<'a>(values: &'a [Value], key: &str, shape: Shape, native: bool) -> Replay<'a> {
    let mut wrappers = BTreeMap::new();
    let mut cases = Vec::new();
    for (i, value) in values
        .iter()
        .enumerate()
        .filter(|(_, value)| value["shape"] == key)
    {
        let row = Row::read(shape, value);
        let packet_input =
            row.op == "from_int" && matches!(row.integer_width() * shape.lanes, 128 | 256);
        for integer_packet in [false, true]
            .into_iter()
            .take(1 + usize::from(packet_input))
        {
            let name = row.name(integer_packet);
            wrappers
                .entry(name.clone())
                .or_insert_with(|| row.wrapper(&name, integer_packet, native));
            cases.push((i, name, Row::read(shape, value)));
        }
    }
    Replay {
        source: wrappers.into_values().collect(),
        cases,
    }
}

pub(super) fn packet_words(source: &mut String, shape: Shape) -> Vec<String> {
    let Shape { width, lanes } = shape;
    writeln!(
        source,
        "    let mut bits: Inline[u{width}, {lanes}] = [0u{width}; {lanes}]"
    )
    .unwrap();
    writeln!(source, "    inline.set_lanes(mut bits, 0, result)").unwrap();
    (0..lanes)
        .map(|i| {
            let word = format!("bits[{i}]");
            if width == 64 {
                word
            } else {
                format!("int.widen({word})")
            }
        })
        .collect()
}
