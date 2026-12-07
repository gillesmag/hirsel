//! Finite operator and tape commands over the shared CLI presentation.
use super::{context::Target, state_json};
use crate::operator::{Answer, Ask, Class, Phase};
use hirsel_cli_args::{self as cli, OpGetOption, Request};
pub(crate) use hirsel_cli_output::*;
use hirsel_core_ids::hex;
use serde_json::json;

pub(super) fn restore_refusal(failure: &Failure) -> Class {
    match failure.refusal.exit_class {
        ExitClass::Invalid | ExitClass::NeedsFlag => Class::Invalid,
        ExitClass::Blocked => Class::Busy,
        _ => Class::Store,
    }
}

pub(crate) fn get(request: Request<OpGetOption>) -> i32 {
    let machine = request.options.contains(&OpGetOption::Json);
    let mut envelope = Envelope::read("op get");
    if request
        .options
        .iter()
        .any(|o| matches!(o, OpGetOption::Wait(_)))
    {
        envelope.contract = ContractMode::Wait;
    }
    if let Err(failure) = observe(request, &mut envelope) {
        envelope.fail(failure);
    }
    envelope.render(machine)
}

fn observe(mut request: Request<OpGetOption>, envelope: &mut Envelope) -> Result<(), Failure> {
    if let Some(path) = request
        .positional
        .as_deref()
        .and_then(|s| s.strip_prefix('@'))
    {
        let reply = super::saved_plan::read(path)?;
        request.positional = Some(super::saved_plan::SavedPlan::parse(&reply)?.id.into());
    }
    if request
        .positional
        .as_deref()
        .is_some_and(|s| s.starts_with("store/"))
    {
        return super::pitr_decision::get(request, envelope);
    }
    let (authority, id) = hirsel_cli_args::operation_id(request.positional.as_deref())
        .map_err(|e| Failure::input("operation", e))?;
    let mut context = None;
    let mut wait = None;
    for option in request.options {
        match option {
            OpGetOption::Context(name) => context = Some(name),
            OpGetOption::Wait(limit) => wait = Some(super::wait::Wait::start(limit)?),
            OpGetOption::Json => {}
        }
    }
    let target = Target::resolve(context.as_deref())?;
    envelope.set_target(json!(target));
    let qualified = format!("host/{authority:032x}/{}", hex::encode(&id));
    envelope.set_operation(json!({
        "kind":"host",
        "authority":format!("{authority:032x}"),
        "request_id":hex::encode(&id),
        "id":qualified,
        "evidence":"authority_catalog"
    }));
    loop {
        let query = Ask::Status(id.to_vec());
        let answer = target.query(authority, &query, wait.as_ref())?;
        let (d, principal, group, phase) = match answer {
            Answer::State(d, principal, group, _, phase) if d == id => (d, principal, group, phase),
            Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
            _ => return Err(Failure::damaged("host did not return the requested row")),
        };
        envelope.target_mut()["group"] = json!(group.name);
        envelope.target_mut()["incarnation"] = json!(group.incarnation.to_string());
        let effect = match &phase {
            Phase::Retired => Effect::Retired,
            Phase::AwaitStore(_) => Effect::AwaitingStore,
            Phase::Retiring => Effect::Retiring,
            Phase::Installed(..) => Effect::Committed,
            Phase::Undecided(..) | Phase::Pending(..) => Effect::Possible,
            _ => Effect::None,
        };
        let state = state_json(&d, &principal, &group, &phase);
        let phase_label = state["phase"].as_str().map(str::to_owned);
        envelope.set_result(state);
        if matches!(phase, Phase::AwaitDecision(_)) {
            match target.query(authority, &Ask::Plan(id.to_vec()), wait.as_ref())? {
                Answer::Plan(plan, hash) => {
                    super::conversation::validate(&plan, &hash, authority, &id)?;
                    let principal = envelope.result_mut()["principal"].take();
                    let mut plan_val = super::conversation::plan_json(&plan, &hash);
                    plan_val["principal"] = principal;
                    envelope.set_result(plan_val);
                }
                Answer::State(..) => continue,
                Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
                _ => return Err(Failure::damaged("expected the held plan")),
            }
        }
        envelope.outcome = Outcome {
            kind: "Observed".into(),
            effect,
            phase: phase_label.clone(),
        };
        envelope.next.clear();
        if !matches!(
            phase,
            Phase::Retired | Phase::Installed(..) | Phase::Failed(..)
        ) {
            let action = if matches!(phase, Phase::AwaitDecision(..)) {
                next_op_decide(qualified.clone(), None)
            } else {
                next_op_get(qualified.clone())
            };
            envelope.next.push(action);
        }
        let Some(wait) = &wait else { return Ok(()) };
        let (kind, failure) = match phase {
            Phase::Installed(_, _, report)
                if matches!(report.pause, crate::operator::Pause::StartFailed(_)) =>
            {
                (
                    "Failed",
                    Some(Failure::negative(
                        RefusalCode::Failed,
                        "installed workload failed to start",
                    )),
                )
            }
            Phase::Retired | Phase::Installed(..) => ("Completed", None),
            Phase::Failed(_, detail, _) => (
                "Failed",
                Some(Failure::negative(RefusalCode::Failed, &detail)),
            ),
            Phase::Undecided(..) => (
                "Undecided",
                Some(Failure::blocked(
                    RefusalCode::Unavailable,
                    "operation outcome is undecided",
                )),
            ),
            Phase::AwaitDecision(..) => (
                "AwaitDecision",
                Some(Failure::decision_required("operation awaits decision")),
            ),
            _ => {
                wait.poll()?;
                continue;
            }
        };
        if let Some(failure) = failure {
            envelope.fail(failure);
        }
        envelope.outcome.kind = kind.into();
        envelope.outcome.phase = phase_label;
        return Ok(());
    }
}

pub(crate) fn tape_export(req: Request<cli::TapeOption>) -> i32 {
    use cli::TapeOption as O;
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = ContractMode::Execute;
    let result = (|| {
        let source = req
            .positional
            .ok_or_else(|| Failure::input("tape", "select a tape file"))?;
        let outputs = req
            .options
            .iter()
            .filter_map(|o| match o {
                O::TapeOut(path) => Some(path),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [out] = outputs.as_slice() else {
            return Err(Failure::input("out", "supply exactly one --out FILE"));
        };
        let inspect = req.command.name == "tape inspect";
        if inspect && !req.options.contains(&O::IncludeCredentials) {
            return Err(Failure::input(
                "include-credentials",
                "tape inspect requires --include-credentials",
            ));
        }
        if inspect {
            crate::tape_cli::inspect_to(source.as_ref(), out.as_ref())
                .map_err(|error| Failure::authority(Class::Invalid, error.to_string()))?;
        } else {
            let state = req.options.iter().find_map(|option| match option {
                O::HostState(path) => Some(std::path::PathBuf::from(path)),
                _ => None,
            });
            super::desk::export(source.as_ref(), out.as_ref(), state)?;
        }
        env.set_result(json!({"file":out}));
        env.set_outcome("Exported", Effect::Committed);
        Ok(())
    })();
    if let Err(error) = result {
        env.fail(error);
    }
    env.render(json)
}

#[cfg(test)]
#[path = "finite_render_tests.rs"]
mod render_tests;
