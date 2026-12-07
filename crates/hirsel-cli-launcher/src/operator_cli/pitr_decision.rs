//! The caller keeps review coordinates outside either Store. One immutable vote
//! survives process loss. Publication is idempotent at the exact Store boundary.
use super::{
    context::Target,
    finite::{Envelope, Failure},
    pitr::{self, RestorePlan},
    receipt,
    wait::Wait,
};
use crate::operator::{Answer, Ask, Class};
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
    use hirsel_cli_output::Effect;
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
/// A local restore receipt and its exact destination, held for one operator request.
pub struct LocalDecision {
    path: PathBuf,
    plan: StorePlan,
}

impl LocalDecision {
    pub fn load(op: &str) -> Result<Self, Failure> {
        let (path, plan) = load(op)?;
        Ok(Self { path, plan })
    }

    pub fn held(&self, env: &mut Envelope) {
        self.plan.held(env);
    }

    pub fn observe(&self, env: &mut Envelope) -> Result<bool, Failure> {
        observe(&self.path, &self.plan, env)
    }

    pub fn digest(&self) -> String {
        self.plan.digest()
    }

    pub fn settle(&self, approved: bool, env: &mut Envelope) -> Result<(), Failure> {
        settle(&self.path, &self.plan, approved, env)
    }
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
    outcome: hirsel_cli_output::Outcome,
    result: Option<serde_json::Value>,
    next: Vec<hirsel_cli_output::NextAction>,
    held: serde_json::Value,
}

pub fn host_id(op: &str) -> Result<Vec<u8>, Failure> {
    let id = hirsel_cli_args::store_request_id(op).map_err(|e| Failure::input("operation", e))?;
    Ok(hex::decode(id).expect("validated restore operation ID"))
}

pub fn host_exchange(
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
            hirsel_cli_output::NextAction::OpDecide { argv, .. }
            | hirsel_cli_output::NextAction::Argv { argv, .. } => {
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
        Err(failure) => Answer::Error(restore_refusal(&failure), failure.to_string()),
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

pub fn restore_refusal(failure: &Failure) -> Class {
    match failure.refusal.exit_class {
        hirsel_cli_output::ExitClass::Invalid | hirsel_cli_output::ExitClass::NeedsFlag => {
            Class::Invalid
        }
        hirsel_cli_output::ExitClass::Blocked => Class::Busy,
        _ => Class::Store,
    }
}
