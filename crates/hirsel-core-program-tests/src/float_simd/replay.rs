use hirsel_core_eval::{Nans, Outcome, Revisions, run_nans, run_nans_into};
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write as _};

const WORDS: &str = include_str!("../../../../core/front/fixtures/float-simd/words.jsonl");
const MODES: [Nans; 2] = [Nans::Canonical, Nans::Scrambled];

#[derive(Clone, Copy)]
struct Shape {
    width: usize,
    lanes: usize,
}

impl Shape {
    fn packet(self, kind: char) -> String {
        format!("Simd[{kind}{}, {}]", self.width, self.lanes)
    }

    fn pack_words(self, words: &[u64]) -> Vec<u64> {
        match self.width {
            32 => words.chunks_exact(2).map(|w| w[0] | w[1] << 32).collect(),
            64 => words.to_vec(),
            _ => unreachable!(),
        }
    }
}

struct Row<'a> {
    shape: Shape,
    op: &'a str,
    args: Vec<Vec<u64>>,
    want: Vec<u64>,
    integer: Option<&'a str>,
    index: Option<u64>,
    indices: Vec<u64>,
    error: Option<&'a str>,
}

impl<'a> Row<'a> {
    fn read(shape: Shape, value: &'a Value) -> Self {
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

    fn result_shape(&self) -> Shape {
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

    fn integer_width(&self) -> usize {
        self.integer.unwrap()[1..].parse().unwrap()
    }

    fn name(&self, integer_packet: bool) -> String {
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

    fn wrapper(&self, name: &str, integer_packet: bool) -> String {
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
                        params.push(format!("{param}: u{width}"));
                        format!("float.from_bits{width}({param})")
                    }
                    b'i' => {
                        params.push(format!("{param}: u{}", self.integer_width()));
                        format!("int.truncate({param})")
                    }
                    _ => {
                        params.push(format!("{param}: {kind}"));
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
        format!(
            "fn {name}({}) -> {return_type} {{\n{body}}}\n",
            params.join(", ")
        )
    }

    fn check(&self, module: &crate::SourceProgram, function: hirsel_core_ir::FuncId, label: &str) {
        let args: Vec<_> = self.args.iter().flatten().copied().collect();
        let revisions = Revisions::new();
        for mode in MODES {
            if self.op == "to_int" {
                let mut destination = vec![0; 8 * (self.shape.lanes + 1)];
                let (report, _) = run_nans_into(
                    module,
                    function,
                    &args,
                    4096,
                    mode,
                    Some(&mut destination),
                    100_000,
                    &revisions,
                );
                assert_eq!(
                    report.outcome,
                    Outcome::Returned(vec![]),
                    "{label}, {mode:?}"
                );
                let got: Vec<_> = destination
                    .chunks_exact(8)
                    .map(|w| u64::from_le_bytes(w.try_into().unwrap()))
                    .collect();
                let want = match self.error {
                    None => [vec![0], self.want.clone()].concat(),
                    Some("NaN") => vec![1; self.shape.lanes + 1],
                    Some("OutOfRange") => vec![2; self.shape.lanes + 1],
                    Some(error) => panic!("unknown conversion error {error}"),
                };
                assert_eq!(got, want, "{label}, {mode:?}");
            } else {
                let want = if self.want.len() == 1 {
                    self.want.clone()
                } else {
                    self.result_shape().pack_words(&self.want)
                };
                let (report, _) = run_nans(module, function, &args, 4096, mode);
                assert_eq!(report.outcome, Outcome::Returned(want), "{label}, {mode:?}");
            }
        }
    }
}

#[test]
fn float_simd_evaluator() {
    let values: Vec<Value> = WORDS
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut rows = 0;
    let mut word_runs = 0;
    let mut transport_runs = 0;
    for (key, shape) in [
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
    ] {
        let mut wrappers = BTreeMap::new();
        let mut cases = Vec::new();
        for (i, value) in values
            .iter()
            .enumerate()
            .filter(|(_, value)| value["shape"] == key)
        {
            rows += 1;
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
                    .or_insert_with(|| row.wrapper(&name, integer_packet));
                cases.push((i, name));
            }
        }
        let mut source: String = wrappers.into_values().collect();
        source.push_str(&transport::source(shape));
        let (module, names) = crate::SourceProgram::lower(&source, None);
        word_runs += MODES.len() * cases.len();
        for (i, name) in cases {
            Row::read(shape, &values[i]).check(
                &module,
                names[&name],
                &format!("{key} row {} {name}", i + 1),
            );
        }
        transport_runs += transport::check(&module, &names, shape);
    }
    println!(
        "{rows} stored rows, {word_runs} word runs, {transport_runs} transport and bounds runs"
    );
    assert_eq!(rows, values.len(), "each stored oracle row must run");
}

mod transport;
