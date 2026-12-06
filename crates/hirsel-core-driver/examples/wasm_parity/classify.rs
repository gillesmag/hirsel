//! `--classify FILE`: the rows of W2.6's classifier report. Each module the corpus
//! would run is classified under each variant and its calls are counted on Eval;
//! one JSON line per module and variant is appended to FILE. A D function that
//! calls an F function or holds a frame-class site fails the row (W2.4).
use super::exec::{CallSpec, Outcome, describe_outcome, eval_args, eval_outcome};
use hirsel_core_eval::{self as eval, CallKey};
use hirsel_core_ir::{Callee, FuncId, Module};
use hirsel_llvm_lazy::core::compute::classify::{
    Cause, Classification, Constants, Form, Frame, Hooks, Options, Reason, SiteWord, classify,
};
use serde_json::json;
use std::{collections::BTreeMap, error::Error, fs, io::Write as _, path::Path};

/// The verdict variant first; each other one changes one input.
const VARIANTS: [(&str, Options); 4] = [
    (
        "g0",
        Options {
            constants: Constants::G0,
            hooks: Hooks::FinalizerAndClone,
            site_word: SiteWord::Indirect,
        },
    ),
    (
        "spec-caps",
        Options {
            constants: Constants::SPEC,
            hooks: Hooks::FinalizerAndClone,
            site_word: SiteWord::Indirect,
        },
    ),
    (
        "finalizer-only",
        Options {
            constants: Constants::G0,
            hooks: Hooks::Finalizer,
            site_word: SiteWord::Indirect,
        },
    ),
    (
        "no-site-word",
        Options {
            constants: Constants::G0,
            hooks: Hooks::FinalizerAndClone,
            site_word: SiteWord::None,
        },
    ),
];

fn name(module: &Module, f: FuncId) -> String {
    let id = module.identity(module.functions[f.index()].instance);
    if id.dictionaries.is_empty() && id.closures.is_empty() {
        id.definition.to_string()
    } else {
        format!("{}#{}", id.definition, &id.symbol()[1..9])
    }
}

fn cause(c: Cause) -> &'static str {
    match c {
        Cause::Cycle => "cycle",
        Cause::HookDrop => "hook drop",
        Cause::Reserved => "reserved class",
        Cause::SlotCap => "slot cap",
        Cause::DepthCap => "depth cap",
        Cause::PackExport => "pack export",
    }
}

fn kind(r: &Reason) -> String {
    match r {
        Reason::Own(c) => cause(*c).into(),
        Reason::Reaches { cause: c, .. } => format!("reaches {}", cause(*c)),
        Reason::Poisoned { .. } => "poisoned indirect class".into(),
    }
}

/// The W2.4 law, from the module's own calls: every direct callee of a D
/// function is D, and its every indirect site is in a direct class.
fn violations(module: &Module, c: &Classification) -> Vec<String> {
    let mut out = Vec::new();
    for (i, function) in module.functions.iter().enumerate() {
        let f = FuncId(i as u32);
        let (Some(body), Some(Form::D)) = (&function.body, c.form(f)) else {
            continue;
        };
        for call in &body.calls {
            match call.callee {
                Callee::Direct(g) if c.form(g) == Some(Form::F) => {
                    out.push(format!("D {} calls F {}", name(module, f), name(module, g)))
                }
                Callee::Indirect(_) if !c.direct_site(module, call.signature) => out.push(format!(
                    "D {} holds a frame-class site {}",
                    name(module, f),
                    c.site_type(module, call.signature)
                )),
                Callee::PackExport(_) => {
                    out.push(format!("D {} holds a pack export call", name(module, f)))
                }
                _ => {}
            }
        }
    }
    out
}

/// Classify `module`, count its calls on Eval, and append one row per variant to
/// `file`. Returns the row's failures: law violations, and Eval outcomes that
/// differ from `baseline` (the same calls on the module native and Eval run).
pub fn record(
    file: &Path,
    label: &str,
    module: &Module,
    calls: &[CallSpec],
    baseline: Option<&[Outcome]>,
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut problems = Vec::new();
    let mut counts: BTreeMap<CallKey, u64> = BTreeMap::new();
    let mut outcomes = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        let (report, checked) =
            eval::run_counting_calls(module, call.func, &eval_args(module, call), call.limit);
        let outcome = eval_outcome(module, call, report.outcome);
        if let Some(want) = baseline.map(|b| &b[i])
            && *want != outcome
        {
            problems.push(format!(
                "{}: eval of the compute module {}, of the native module {}",
                call.label,
                describe_outcome(&outcome),
                describe_outcome(want)
            ));
        }
        outcomes.push(describe_outcome(&outcome));
        for (k, n) in checked.calls {
            *counts.entry(k).or_default() += n;
        }
    }
    let mut into: BTreeMap<FuncId, u64> = BTreeMap::new();
    for (k, n) in &counts {
        let (CallKey::Direct(f) | CallKey::Indirect { callee: f, .. } | CallKey::Hook(f)) = *k;
        *into.entry(f).or_default() += n;
    }
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    for (variant, options) in VARIANTS {
        let c = classify(module, options);
        let law = violations(module, &c);
        if variant == VARIANTS[0].0 {
            problems.extend(law.iter().map(|v| format!("{label}: {v}")));
        }
        let (mut d, mut f) = (0usize, 0usize);
        for form in c.form.iter().flatten() {
            match form {
                Form::D => d += 1,
                Form::F => f += 1,
            }
        }
        // Dynamic calls by the form they land in, F calls by why.
        let (mut dyn_d, mut dyn_f, mut external) = (0u64, 0u64, 0u64);
        let mut f_by: BTreeMap<String, u64> = BTreeMap::new();
        let mut results: BTreeMap<usize, u64> = BTreeMap::new();
        for (k, &n) in &counts {
            let (landed, why, signature) = match *k {
                CallKey::Direct(g) => match c.form(g) {
                    Some(Form::D) => (Some(Form::D), String::new(), None),
                    Some(Form::F) => (Some(Form::F), kind(&c.reason[&g]), None),
                    None => (None, String::new(), None),
                },
                CallKey::Indirect { signature, .. } => {
                    if c.direct_site(module, signature) {
                        (Some(Form::D), String::new(), Some(signature))
                    } else {
                        (Some(Form::F), "frame-class site".into(), Some(signature))
                    }
                }
                CallKey::Hook(_) => (Some(Form::F), "hook entry".into(), None),
            };
            match landed {
                Some(Form::D) => {
                    dyn_d += n;
                    let callee = match *k {
                        CallKey::Direct(g) => g,
                        CallKey::Indirect { callee, .. } | CallKey::Hook(callee) => callee,
                    };
                    let sig = signature.unwrap_or(module.functions[callee.index()].signature);
                    *results
                        .entry(module.signatures[sig.index()].results.len())
                        .or_default() += n;
                }
                Some(Form::F) => {
                    dyn_f += n;
                    *f_by.entry(why).or_default() += n;
                }
                None => external += n,
            }
        }
        let mut reasons: Vec<_> = c
            .reason
            .iter()
            .map(|(&g, r)| {
                let mut row = json!({
                    "function": name(module, g),
                    "reason": kind(r),
                    "cause": cause(r.cause()),
                    "calls": into.get(&g).copied().unwrap_or(0),
                });
                match r {
                    Reason::Own(_) => {}
                    Reason::Reaches { root, via, .. } => {
                        row["root"] = name(module, *root).into();
                        row["via"] = name(module, *via).into();
                    }
                    Reason::Poisoned {
                        class,
                        member,
                        root,
                        ..
                    } => {
                        row["root"] = name(module, *root).into();
                        row["member"] = name(module, *member).into();
                        row["class"] = class.to_string().into();
                    }
                }
                row
            })
            .collect();
        reasons.sort_by_key(|r| std::cmp::Reverse(r["calls"].as_u64()));
        let classes: Vec<_> = c
            .classes
            .iter()
            .filter(|(_, class)| class.sites > 0)
            .map(|(ty, class)| {
                json!({
                    "type": ty.to_string(),
                    "members": class.members.len(),
                    "sites": class.sites,
                    "frame": match class.frame {
                        None => serde_json::Value::Null,
                        Some(Frame::Reserved) => "reserved".into(),
                        Some(Frame::Member(m)) => name(module, m).into(),
                    },
                })
            })
            .collect();
        let d_max = |m: &BTreeMap<FuncId, u64>| {
            m.iter()
                .filter(|(g, _)| c.form(**g) == Some(Form::D))
                .map(|(_, &v)| v)
                .max()
                .unwrap_or(0)
        };
        let row = json!({
            "label": label,
            "variant": variant,
            "functions": {"d": d, "f": f},
            "dynamic": {"d": dyn_d, "f": dyn_f, "external": external, "f_by": f_by},
            "results_per_d_call": results,
            "d_max": {"slots": d_max(&c.slots), "depth": d_max(&c.depth)},
            "f_functions": reasons,
            "indirect_classes": classes,
            "law": law,
            "outcomes": outcomes,
        });
        writeln!(out, "{row}")?;
    }
    Ok(problems)
}
