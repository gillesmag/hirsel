//! Operator-side review and submission of Store restore decisions.
use super::{
    decision::{self, DecisionSource},
    finite::{Envelope, Failure},
    saved_plan::SavedPlan,
    wait::Wait,
};
use crate::operator::Ask;
use hirsel_cli_args::{OpGetOption, Request};
use hirsel_cli_launcher::operator_cli::pitr_decision::{LocalDecision, host_exchange, host_id};
use hirsel_config_schema::host_v1::{Decision, Verdict};
use hirsel_core_ids::hex;
use std::io::Write;

pub fn get(req: Request<OpGetOption>, env: &mut Envelope) -> Result<(), Failure> {
    let mut wait = None;
    let mut context = None;
    for o in req.options {
        match o {
            OpGetOption::Json => (),
            OpGetOption::Wait(w) => wait = Some(Wait::start(w)?),
            OpGetOption::Context(value) => context = Some(value),
        }
    }
    let op = req.positional.as_deref().unwrap_or_default();
    let terminal = if let Some(context) = context {
        host_exchange(&context, &Ask::RestoreGet(host_id(op)?), wait.as_ref(), env)?;
        matches!(env.outcome.kind.as_str(), "Completed" | "Refused")
    } else {
        let p = LocalDecision::load(op)?;
        p.observe(env)?
    };
    if wait.is_some() {
        if terminal {
            if env.outcome.kind == "Refused" {
                env.fail(Failure::negative(
                    super::finite::RefusalCode::Failed,
                    "store restore was refused",
                ));
            }
        } else {
            let kind = env.outcome.kind.clone();
            env.fail(Failure::decision_required("store restore is not terminal"));
            env.outcome.kind = kind;
        }
    }
    Ok(())
}
pub fn decide(
    op: &str,
    saved: Option<&SavedPlan<'_>>,
    source: DecisionSource,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let p = LocalDecision::load(op)?;
    if let Some(saved) = saved {
        p.held(env);
        saved.check(env.result_ref())?;
    }
    p.observe(env)?;
    let (d, approval) = source.read(|reader, tty| {
        writeln!(
            tty,
            "{}",
            serde_json::to_string_pretty(env.result_ref()).unwrap()
        )
        .map_err(Failure::io)?;
        Ok(Decision {
            plan_digest: p.digest(),
            verdict: decision::read_verdict(reader, tty)?,
            all: None,
            entries: Vec::new(),
        })
    })?;
    if hex::decode(&d.plan_digest) != hex::decode(&p.digest())
        || d.all.is_some()
        || !d.entries.is_empty()
    {
        return Err(Failure::input(
            "decision",
            "expected the exact restore plan digest and no entry fates",
        ));
    }
    let approved = d.verdict == Verdict::Approve;
    if let Some(w) = wait {
        w.remaining()?;
    }
    if let Some(approval) = approval {
        approval.write()?;
    }
    p.settle(approved, env)?;
    if wait.is_some() && !approved {
        env.fail(Failure::negative(
            super::finite::RefusalCode::Failed,
            "store restore decision refused",
        ));
    }
    Ok(())
}

pub fn decide_host(
    context: &str,
    op: &str,
    saved: Option<&SavedPlan<'_>>,
    source: DecisionSource,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let id = host_id(op)?;
    let held = host_exchange(context, &Ask::RestoreGet(id.clone()), wait, env)?;
    if let Some(saved) = saved {
        saved.check(&held)?;
        if saved.authority != env.operation.as_ref().and_then(|o| o["authority"].as_str()) {
            return Err(Failure::input("context", "plan belongs to another catalog"));
        }
    }
    let (decision, approval) = source.read(|reader, tty| {
        writeln!(tty, "{}", serde_json::to_string_pretty(&held).unwrap()).map_err(Failure::io)?;
        Ok(Decision {
            plan_digest: held["plan_digest"].as_str().unwrap_or_default().into(),
            verdict: decision::read_verdict(reader, tty)?,
            all: None,
            entries: Vec::new(),
        })
    })?;
    let digest = hex::decode(&decision.plan_digest)
        .filter(|digest| digest.len() == 32)
        .ok_or_else(|| Failure::input("decision", "expected a SHA-256 plan digest"))?;
    if hex::encode(&digest) != held["plan_digest"]
        || decision.all.is_some()
        || !decision.entries.is_empty()
    {
        return Err(Failure::input(
            "decision",
            "expected the exact restore plan digest and no entry fates",
        ));
    }
    if let Some(approval) = approval {
        approval.write()?;
    }
    let approved = decision.verdict == Verdict::Approve;
    if approved {
        env.outcome.effect = super::finite::Effect::Possible;
    }
    host_exchange(
        context,
        &Ask::RestoreDecide(id, digest, approved),
        wait,
        env,
    )?;
    if wait.is_some() && !approved {
        env.fail(Failure::negative(
            super::finite::RefusalCode::Failed,
            "store restore decision refused",
        ));
    }
    Ok(())
}
