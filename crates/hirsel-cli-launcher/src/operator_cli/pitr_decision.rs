//! The caller keeps review coordinates outside either Store. One immutable vote
//! survives process loss. Publication is idempotent at the exact Store boundary.
use super::{
    context::Target,
    decision::{self, DecisionSource},
    finite::{Envelope, Failure},
    pitr::{self, RestorePlan},
    receipt,
    saved_plan::SavedPlan,
    wait::Wait,
};
use crate::operator::{Answer, Ask, Class};
use hirsel_cli_args::{OpGetOption, Request};
use hirsel_config_schema::host_v1::{Decision, Verdict};
use hirsel_core_ids::hex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(super) use super::receipt::operations_dir;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum StorePlan {
    Restore(RestorePlan),
    Bucket(super::bucket::BucketPlan),
}
impl StorePlan {
    fn attempt(&self) -> &str {
        match self {
            Self::Restore(p) => &p.attempt,
            Self::Bucket(p) => &p.attempt,
        }
    }
    fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(&Sha256::digest(
            serde_json::to_vec(self).expect("serializable store decision"),
        ))
    }
    pub(super) fn held(&self, env: &mut Envelope) {
        match self {
            Self::Restore(p) => p.held(&self.digest(), env),
            Self::Bucket(p) => p.held(&self.digest(), env),
        }
    }
    fn publish(&self, path: &Path) -> Result<serde_json::Value, Failure> {
        match self {
            Self::Restore(p) => p.publish(path),
            Self::Bucket(p) => p.publish(),
        }
    }
}
fn path(id: &str) -> Result<PathBuf, Failure> {
    Ok(operations_dir()?.join(format!("store-{id}.json")))
}
pub(super) fn save_plan(plan: &StorePlan) -> Result<(), Failure> {
    receipt::persist(&path(plan.attempt())?, plan).map_err(Failure::io)
}
pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Failure> {
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Failure::io(e)),
    };
    let m = f.metadata().map_err(Failure::io)?;
    if !m.is_file() || m.uid() != crate::operator::operator_uid() || m.mode() & 0o077 != 0 {
        return Err(Failure::input("receipt", "untrusted operation receipt"));
    }
    serde_json::from_reader(f)
        .map(Some)
        .map_err(Failure::damaged)
}
fn load(op: &str) -> Result<(PathBuf, StorePlan), Failure> {
    let id = hirsel_cli_args::store_request_id(op).map_err(|e| Failure::input("operation", e))?;
    let path = path(id)?;
    let p: StorePlan =
        read(&path)?.ok_or_else(|| Failure::input("operation", "unknown store operation"))?;
    if p.attempt() != id {
        return Err(Failure::damaged("receipt names another attempt"));
    }
    Ok((path, p))
}
pub(super) fn once<T: Serialize + DeserializeOwned + PartialEq>(
    p: &Path,
    v: &T,
) -> Result<(), Failure> {
    match receipt::persist(p, v) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && read::<T>(p)?.as_ref() == Some(v) => {
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(Failure::input(
            "decision",
            "a different decision already exists",
        )),
        Err(e) => Err(Failure::io(e)),
    }
}
fn observe(path: &Path, plan: &StorePlan, env: &mut Envelope) -> Result<bool, Failure> {
    use super::finite::Effect;
    plan.held(env);
    if let Some(approved) = read::<bool>(&path.with_extension("decision.json"))? {
        if approved {
            env.set_outcome("Undecided", Effect::Possible);
            let previous = read::<serde_json::Value>(&path.with_extension("published.json"))?;
            let live = match plan {
                StorePlan::Restore(p) => p.observe(&path.with_extension("directory.json"))?,
                StorePlan::Bucket(p) => p.observe()?,
            };
            if previous.is_some() && previous != live {
                return Err(Failure::damaged(
                    "published child no longer matches the destination",
                ));
            }
            if let Some(done) = live {
                env.set_result(done);
                env.set_outcome("Completed", Effect::Committed);
                env.next.clear();
                return Ok(true);
            }
        }
        if approved {
            env.set_outcome("Undecided", Effect::Possible);
        } else {
            env.set_outcome("Refused", Effect::None);
            env.next.clear();
        }
        return Ok(!approved);
    }
    Ok(false)
}
pub(super) fn get(req: Request<OpGetOption>, env: &mut Envelope) -> Result<(), Failure> {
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
        let (path, p) = load(op)?;
        observe(&path, &p, env)?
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
pub(super) fn decide(
    op: &str,
    saved: Option<&SavedPlan<'_>>,
    source: DecisionSource,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let (path, p) = load(op)?;
    if let Some(saved) = saved {
        p.held(env);
        saved.check(env.result_ref())?;
    }
    observe(&path, &p, env)?;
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
    settle(&path, &p, approved, env)?;
    if wait.is_some() && !approved {
        env.fail(Failure::negative(
            super::finite::RefusalCode::Failed,
            "store restore decision refused",
        ));
    }
    Ok(())
}

pub(super) fn decide_host(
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

fn settle(path: &Path, p: &StorePlan, approved: bool, env: &mut Envelope) -> Result<(), Failure> {
    once(&path.with_extension("decision.json"), &approved)?;
    if approved && !observe(path, p, env)? {
        let done = p.publish(&path.with_extension("directory.json"))?;
        once(&path.with_extension("published.json"), &done)?;
    }
    observe(path, p, env)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct HostPlan {
    intent: String,
    plan: StorePlan,
}

#[derive(Deserialize, Serialize)]
struct RestoreReply {
    target: Option<serde_json::Value>,
    operation: Option<serde_json::Value>,
    outcome: super::finite::Outcome,
    result: Option<serde_json::Value>,
    next: Vec<super::finite::NextAction>,
    held: serde_json::Value,
}

fn host_id(op: &str) -> Result<Vec<u8>, Failure> {
    let id = hirsel_cli_args::store_request_id(op).map_err(|e| Failure::input("operation", e))?;
    Ok(hex::decode(id).expect("validated restore operation ID"))
}

pub(super) fn host_exchange(
    context: &str,
    ask: &Ask,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<serde_json::Value, Failure> {
    let target = Target::resolve(Some(context))?;
    let authority = target.authority()?;
    let id = match ask {
        Ask::RestorePlan(id, ..) | Ask::RestoreGet(id) | Ask::RestoreDecide(id, ..) => {
            hex::encode(id)
        }
        _ => return Err(Failure::damaged("expected a restore request")),
    };
    let authority_hex = format!("{authority:032x}");
    let expected_op_id = format!("store/{id}");
    env.set_operation(json!({"kind":"store","id":expected_op_id,"request_id":id,
        "authority":authority_hex}));
    let observer;
    let wait = match wait {
        Some(wait) => wait,
        None => {
            observer = Wait::start(None)?;
            &observer
        }
    };
    let RestoreReply {
        target,
        operation,
        outcome,
        result,
        mut next,
        held,
    } = match target.query(authority, ask, Some(wait))? {
        Answer::Restore(bytes) => serde_json::from_slice(&bytes).map_err(Failure::damaged)?,
        Answer::Error(class, why) => return Err(Failure::authority(class, why)),
        _ => return Err(Failure::damaged("expected a restore reply")),
    };
    let Some(mut operation) = operation else {
        return Err(Failure::damaged("restore reply omitted operation"));
    };
    if operation["request_id"] != id || operation["id"] != expected_op_id {
        return Err(Failure::damaged("restore reply names another operation"));
    }
    for action in &mut next {
        match action {
            super::finite::NextAction::OpDecide { argv, .. }
            | super::finite::NextAction::Argv { argv, .. } => {
                argv.push("--context".into());
                argv.push(context.to_owned());
            }
            _ => {}
        }
    }
    env.target = target;
    operation["authority"] = json!(authority_hex);
    env.operation = Some(operation);
    env.outcome = outcome;
    env.result = result;
    env.next = next;
    Ok(held)
}

pub(crate) fn host_restore(state: &Path, hi: u64, lo: u64, ask: Ask) -> Answer {
    let operations = state
        .join("restore-operations")
        .join(format!("{hi:016x}{lo:016x}"));
    match host_reply(state, &operations, ask) {
        Ok(report) => match serde_json::to_vec(&report) {
            Ok(body) => Answer::Restore(body),
            Err(error) => Answer::Error(Class::Store, error.to_string()),
        },
        Err(failure) => Answer::Error(
            super::finite::restore_refusal(&failure),
            failure.to_string(),
        ),
    }
}

fn host_reply(state: &Path, operations: &Path, ask: Ask) -> Result<RestoreReply, Failure> {
    let id = match &ask {
        Ask::RestorePlan(id, ..) | Ask::RestoreGet(id) | Ask::RestoreDecide(id, ..)
            if id.len() == 16 =>
        {
            hex::encode(id)
        }
        _ => {
            return Err(Failure::input(
                "request-id",
                "expected a 16-byte restore request ID",
            ));
        }
    };
    let path = operations.join(format!("store-{id}.json"));
    let saved: Option<HostPlan> = read(&path)?;
    let intent = receipt::digest(&ask);
    let plan = match &ask {
        Ask::RestorePlan(_, source, target, destination) => match saved {
            Some(known) if known.intent == intent => known.plan,
            Some(_) => {
                return Err(Failure::input(
                    "request-id",
                    "request ID names another restore",
                ));
            }
            None => {
                let source_path = Path::new(source.strip_prefix('@').unwrap_or(source));
                if !source_path.is_absolute() {
                    return Err(Failure::input(
                        "from",
                        "expected an absolute path on the host",
                    ));
                }
                if source.starts_with('@') {
                    super::context::trusted_path(source_path, crate::operator::operator_uid())?;
                    let metadata = std::fs::symlink_metadata(source_path).map_err(Failure::io)?;
                    if !metadata.is_file()
                        || ![0, crate::operator::operator_uid()].contains(&metadata.uid())
                        || metadata.mode() & 0o022 != 0
                    {
                        return Err(Failure::input("from", "expected a trusted host profile"));
                    }
                }
                let dest_path = Path::new(destination.strip_prefix('@').unwrap_or(destination));
                if !dest_path.is_absolute() {
                    return Err(Failure::input(
                        "to",
                        "expected an absolute path on the host",
                    ));
                }
                if destination.starts_with('@') {
                    super::context::trusted_path(dest_path, crate::operator::operator_uid())?;
                    let metadata = std::fs::symlink_metadata(dest_path).map_err(Failure::io)?;
                    if !metadata.is_file()
                        || ![0, crate::operator::operator_uid()].contains(&metadata.uid())
                        || metadata.mode() & 0o022 != 0
                    {
                        return Err(Failure::input("to", "expected a trusted host profile"));
                    }
                }
                let plan = pitr::plan_paths(
                    source,
                    destination,
                    target,
                    Some(state),
                    None,
                    operations,
                    id,
                )?;
                let saved = HostPlan { intent, plan };
                receipt::persist(&path, &saved).map_err(Failure::io)?;
                saved.plan
            }
        },
        _ => {
            saved
                .ok_or_else(|| Failure::input("operation", "unknown host restore"))?
                .plan
        }
    };
    let mut env = Envelope::read("store restore");
    plan.held(&mut env);
    let held = env.result_ref().clone();
    if let Ask::RestoreDecide(_, digest, approved) = ask {
        if hex::encode(&digest) != plan.digest() {
            return Err(Failure::input(
                "decision",
                "expected the exact restore plan digest",
            ));
        }
        settle(&path, &plan, approved, &mut env)?;
    } else {
        observe(&path, &plan, &mut env)?;
    }
    Ok(RestoreReply {
        target: env.inner.target,
        operation: env.inner.operation,
        outcome: env.inner.outcome,
        result: env.inner.result,
        next: env.inner.next,
        held,
    })
}
