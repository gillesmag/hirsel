//! The packet corpus (W11): SEM-11 fixtures and float words under the wasm32 parity sweep.
use super::corpora::{
    CorpusReport, Filter, app_request, make_fn_pub, parse_scalar_arg_str, run_isolating,
};
use super::exec::{ParityEnv, SourceCall};
use hirsel_core_ids::DefPath;
use std::{collections::BTreeMap, error::Error, fs};

/// A function's run lines: each call's text and its argument words.
type Runs = Vec<(String, Vec<u64>)>;

/// The SEM-11 packet fixtures (W11) the C path replays in `wasm_compute/simd.rs`: one
/// module per `expect: run` function or float-words operation, so a list, closure or indirect call in one function
/// does not refuse the D path's packets in the others. Nothing is excluded.
pub fn run_packets(env: &ParityEnv, filter: &Filter) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "packets".into(),
        ..Default::default()
    };
    let root = env.checkout.join("core/front/fixtures");
    let mut ord = 0;
    for name in ["simd-stored", "simd-operations", "simd-differential"] {
        let file = format!("{name}.hirsel");
        let text = fs::read_to_string(root.join(&file))?;
        let mut functions: Vec<(String, Runs)> = Vec::new();
        for line in text
            .lines()
            .filter_map(|l| l.strip_prefix("// expect: run "))
        {
            let call = line.split_once(" = ").map_or(line, |(call, _)| call).trim();
            let (function, args) = call
                .strip_suffix(')')
                .and_then(|s| s.split_once('('))
                .ok_or_else(|| format!("{file}: run line {line}"))?;
            let args = args
                .split(',')
                .filter(|a| !a.trim().is_empty())
                .map(|a| parse_scalar_arg_str(a).ok_or_else(|| format!("{file}: argument {a}")))
                .collect::<Result<Vec<_>, _>>()?;
            match functions.iter_mut().find(|(f, _)| f == function) {
                Some((_, calls)) => calls.push((call.to_owned(), args)),
                None => functions.push((function.to_owned(), vec![(call.to_owned(), args)])),
            }
        }
        for (function, runs) in functions {
            let key = format!("{file}:{function}");
            ord += 1;
            if !filter.matches(&key, ord - 1) {
                continue;
            }
            report.enumerated += 1;
            report.executed += 1;
            let source = make_fn_pub(&text, &function);
            let uses_std = text.lines().any(|l| l == "// library: std");
            let (_temp, request, app) = app_request(env, &source, uses_std)?;
            let export = DefPath::from_full(&format!("app@1/main/{function}")).unwrap();
            let calls: Vec<SourceCall> = runs
                .into_iter()
                .map(|(call, args)| SourceCall {
                    label: format!("{file}:{call}"),
                    export: export.clone(),
                    args,
                    limit: 1_000_000,
                    expected: None,
                })
                .collect();
            let fails = run_isolating(env, &request, &app, &calls);
            report.record(fails);
            if !filter.keep_going && report.failed > 0 {
                return Ok(report);
            }
        }
    }
    // The float words through the C path's adapter: an export per operation that reads
    // one lane of the native wrapper's output array, one module per operation.
    let words = fs::read_to_string(root.join("float-simd/words.jsonl"))?;
    let values = words
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<serde_json::Value>, _>>()?;
    for (key, shape) in float_words::SHAPES {
        let float_words::Replay { source, cases } = float_words::replay(&values, key, shape, true);
        let mut operations: BTreeMap<String, (String, Vec<SourceCall>)> = BTreeMap::new();
        for (line, name, row) in cases {
            let entry = format!("wasm_{name}");
            let (_, calls) = operations.entry(entry.clone()).or_insert_with(|| {
                let params = (0..row.args.iter().map(Vec::len).sum())
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>();
                let mut words = params.clone();
                words.resize(24, "0".into());
                let params = params
                    .iter()
                    .map(|arg| format!(", {arg}: u64"))
                    .collect::<String>();
                let wrapper = format!(
                    "pub fn {entry}(lane: u64{params}) -> u64 {{\n    let words = native_{name}([{}])\n    words[lane]\n}}\n",
                    words.join(", ")
                );
                (wrapper, Vec::new())
            });
            let lanes = match row.error {
                Some(_) => shape.lanes + 1,
                None if row.op == "to_int" => row.want.len() + 1,
                None => row.want.len(),
            };
            let export = DefPath::from_full(&format!("app@1/main/{entry}")).unwrap();
            for lane in 0..lanes as u64 {
                let mut args = vec![lane];
                args.extend(row.args.iter().flatten());
                calls.push(SourceCall {
                    label: format!("words.jsonl:{} {entry} lane {lane}", line + 1),
                    export: export.clone(),
                    args,
                    limit: 1_000_000,
                    expected: None,
                });
            }
        }
        for (entry, (wrapper, calls)) in operations {
            let key = format!("float-simd/{key}:{entry}");
            ord += 1;
            if !filter.matches(&key, ord - 1) {
                continue;
            }
            report.enumerated += 1;
            report.executed += 1;
            let (_temp, request, app) = app_request(env, &(source.clone() + &wrapper), true)?;
            let fails = run_isolating(env, &request, &app, &calls);
            report.record(fails);
            if !filter.keep_going && report.failed > 0 {
                return Ok(report);
            }
        }
    }
    Ok(report)
}

#[path = "../../../hirsel-core-program-tests/src/float_simd/replay/corpus.rs"]
mod float_words;
