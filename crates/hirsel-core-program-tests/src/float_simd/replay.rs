use hirsel_core_eval::{Nans, Outcome, Revisions, run_nans, run_nans_into};
use serde_json::Value;

mod corpus;
mod transport;
use corpus::{Row, SHAPES, Shape};

const WORDS: &str = include_str!("../../../../core/front/fixtures/float-simd/words.jsonl");
const MODES: [Nans; 2] = [Nans::Canonical, Nans::Scrambled];

impl Shape {
    fn pack_words(self, words: &[u64]) -> Vec<u64> {
        match self.width {
            32 => words.chunks_exact(2).map(|w| w[0] | w[1] << 32).collect(),
            64 => words.to_vec(),
            _ => unreachable!(),
        }
    }
}

impl Row<'_> {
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
    for (key, shape) in SHAPES {
        let corpus::Replay { mut source, cases } = corpus::replay(&values, key, shape, false);
        source.push_str(&transport::source(shape));
        let (module, names) = crate::SourceProgram::lower(&source, None);
        word_runs += MODES.len() * cases.len();
        for (i, name, row) in cases {
            rows += usize::from(!name.ends_with("_packet"));
            row.check(
                &module,
                names[&name],
                &format!("{key} row {} {name}", i + 1),
            );
        }
        for mode in MODES {
            transport::cases(shape, |name, args, want| {
                let want = match want {
                    Some(words) if name == "prefix" => Outcome::Returned(words.to_vec()),
                    Some(words) => Outcome::Returned(shape.pack_words(words)),
                    None => Outcome::Failed(vec!["Bounds".to_owned()]),
                };
                let (report, _) = run_nans(&module, names[name], args, 4096, mode);
                assert_eq!(report.outcome, want, "{key} {name}{args:?}, {mode:?}");
                transport_runs += 1;
            });
        }
    }
    println!(
        "{rows} stored rows, {word_runs} word runs, {transport_runs} transport and bounds runs"
    );
    assert_eq!(rows, values.len(), "each stored oracle row must run");
}
