//! The residue arm of the case walker: every `run` line of the residue-specialized
//! module reports what the unspecialized module reports.
use hirsel_core_eval as eval;
use hirsel_core_ir::{FuncId, Module, Param, Ty, wf};
use std::collections::HashMap;

/// The release native plan (`residue::specialize` over the closed module) and its
/// specialized well-formedness, or why either stopped.
pub(super) fn plan(module: &Module) -> Result<Module, String> {
    std::panic::catch_unwind(|| {
        let mut planned = module.clone();
        hirsel_core_ir::residue::specialize(&mut planned, None);
        wf::specialized_module(&planned).map(|()| planned)
    })
    .unwrap_or_else(|stop| {
        Err(format!(
            "residue::specialize stopped: {}",
            panic_text(&*stop)
        ))
    })
}

/// The function and arguments a `run` line's call names.
pub(super) fn call_args(
    module: &Module,
    functions: &HashMap<String, FuncId>,
    call: &str,
) -> Option<Result<(FuncId, Vec<u64>), String>> {
    let (name, args) = call.strip_suffix(')')?.split_once('(')?;
    let Some(&f) = functions.get(name) else {
        return Some(Err(format!("run {call}: `{name}` was not emitted")));
    };
    let sig = &module.signatures[module.functions[f.index()].signature.index()];
    let params: Vec<Ty> = sig
        .params
        .iter()
        .map(|p| match p {
            Param::Value(t) => *t,
            Param::Address { .. } => Ty::Scalar(hirsel_core_layout::Scalar::U64),
        })
        .collect();
    let args: Vec<&str> = args.split(',').filter(|a| !a.is_empty()).collect();
    if args.len() != params.len() {
        return Some(Err(format!(
            "run {call}: {} arguments for {:?}",
            args.len(),
            params
        )));
    }
    let args = params
        .iter()
        .zip(&args)
        .map(|(&t, a)| eval::scalar(t, a))
        .collect();
    Some(Ok((f, args)))
}

pub(super) fn panic_text(stop: &(dyn std::any::Any + Send)) -> &str {
    stop.downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| stop.downcast_ref::<&str>().copied())
        .unwrap_or("no message")
}

/// A run of the residue-specialized module reports the unspecialized run's
/// outcome, failure sites, cleanup trace and stdout (`release_passes.rs`
/// `same_report`, less the budget fields the plan may change).
pub(super) fn same_run(
    module: &Module,
    planned: &Module,
    functions: &HashMap<String, FuncId>,
    call: &str,
) -> Option<String> {
    let Ok((f, args)) = call_args(module, functions, call)? else {
        return None;
    };
    let run = |m: &Module| {
        std::panic::catch_unwind(|| eval::run_nans(m, f, &args, u64::MAX, eval::Nans::Scrambled).0)
            .map_err(|stop| panic_text(&*stop).to_string())
    };
    let (want, got) = match (run(module), run(planned)) {
        (Ok(want), Ok(got)) => (want, got),
        (Err(_), _) => return None,
        (Ok(_), Err(why)) => return Some(format!("run {call}: the evaluator stopped: {why}")),
    };
    [
        (got.outcome != want.outcome)
            .then(|| format!("outcome {:?}, want {:?}", got.outcome, want.outcome)),
        (got.sites != want.sites)
            .then(|| format!("failure sites {:?}, want {:?}", got.sites, want.sites)),
        (got.trace != want.trace).then(|| format!("trace {:?}, want {:?}", got.trace, want.trace)),
        (got.stdout != want.stdout).then(|| "stdout differs".to_string()),
    ]
    .into_iter()
    .flatten()
    .next()
    .map(|e| format!("run {call}: {e}"))
}
