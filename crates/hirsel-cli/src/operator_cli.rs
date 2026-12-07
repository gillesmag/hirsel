//! The operator's commands (launch.md "Starting the host" and "The operator socket").
//! Deploy and decisions use the selected login context over Unix or QUIC.
//! `hirsel tape replay --state` resolves a recording's pin on the host or from its
//! retained local records.
use crate::launcher::session::{Attempt, Group, Wire};
use crate::operator::{self, Answer, Ask, Class, Pause, Phase, Report};
use hirsel_cli_args::{CompilerOption, HostOption, LauncherOption, Request};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::{parse_root, unapproved_foreign};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hex;
use hirsel_core_ir::release_recipe::Recipe;
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(crate) mod adopt;
#[cfg(test)]
mod asset_staging_law;
mod assets;
pub(crate) mod aws_endpoint;
pub(crate) mod bounds;
pub(crate) mod bucket;
pub(crate) mod config;
pub(crate) mod context;
pub(crate) mod control_bucket;
pub(crate) mod fleet_bucket;
pub(crate) use fleet_bucket::bucket_access_key;

pub(crate) fn secret_state(selected: Option<&str>) -> Result<PathBuf, finite::Failure> {
    Ok(context::Target::resolve(selected)?.state()?.to_owned())
}
mod decision;
pub(crate) mod operators;
pub(crate) mod pairing;
mod saved_plan;
pub(crate) mod transport;
pub(crate) use saved_plan::inspect;
#[path = "tape_desk.rs"]
pub(crate) mod desk;
pub(crate) mod pitr;
pub(crate) mod pitr_decision;
mod receipt;
pub(crate) mod repair;
pub(crate) mod retire;
mod stack;
pub(crate) mod store_custody;
pub(crate) mod store_desk;
pub(crate) mod store_horizon;
pub(crate) mod store_process;
pub(crate) mod store_served;
mod submit;
pub(crate) mod tape_capture;
pub(crate) use decision::decide;
pub(crate) use submit::deploy;
mod conversation;
#[cfg(test)]
mod deploy_ergonomics_law;
pub(crate) mod finite;
#[cfg(test)]
mod grants_law;
pub(crate) mod helper_output;
#[cfg(test)]
mod laws;
#[path = "operator_cli/observe.rs"]
pub(crate) mod observe;
pub(crate) mod preview;
mod pump;
#[cfg(test)]
mod scalar_law;
#[cfg(test)]
mod slice2_law;
mod source;
#[cfg(test)]
mod stack_rollback_law;
#[cfg(test)]
mod template_stream_law;
#[cfg(test)]
pub(crate) mod test_root;
pub(crate) mod upgrade;
pub(crate) mod wait;
pub(crate) use wait::Observer;

use preview::{decision_json, grants_text, preview_json};
use pump::Pump;
use source::{Source, submission};

type Error = Box<dyn std::error::Error>;

/// The exit status of an outcome the operator cannot know yet: retry with the same request.
const UNAVAILABLE: i32 = 75;
/// How long replay waits for a running host's pin answer.
const PIN_WAIT: Duration = Duration::from_secs(5);
/// The admission bytes per `Data` frame.
const CHUNK: usize = 256 << 10;

pub(crate) fn installed(name: &str) -> Result<PathBuf, Error> {
    let executable = hirsel_host_tools::compiler_executable()?;
    let installation = hirsel_core_driver::installation::Installed::discover(&executable)?
        .ok_or("hirsel is not running from an installation")?;
    Ok(installation.libexec(name))
}

/// Run the launcher in the foreground with this installation's platform host
/// (launch.md "Starting the host").
pub(crate) fn host(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<HostOption>,
) -> Result<std::convert::Infallible, Error> {
    let mut state = PathBuf::from(crate::launcher::up::STATE);
    let mut options = Vec::new();
    let mut explicit_settings = false;
    for option in invocation.options {
        match option {
            HostOption::HostState(value) => state = PathBuf::from(value),
            HostOption::UpPorts(value) => options.push(LauncherOption::UpPorts(value)),
            HostOption::Joined => options.push(LauncherOption::Joined),
            HostOption::ExternalController => options.push(LauncherOption::ExternalController),
            HostOption::Setting(value) => options.push(LauncherOption::Setting(value)),
            HostOption::SettingsFile(value) => {
                explicit_settings = true;
                options.push(LauncherOption::SettingsFile(value));
            }
        }
    }
    let default = Path::new("/etc/hirsel/host.hcfg");
    if !explicit_settings && default.try_exists()? {
        options.push(LauncherOption::SettingsFile(default.display().to_string()));
    }
    let path = |name: &str| state.join(name).to_string_lossy().into_owned();
    options.extend([
        LauncherOption::HostState(state.to_string_lossy().into_owned()),
        LauncherOption::Control(path(hirsel_bundled::LAUNCHER_SOCKET)),
        LauncherOption::OperatorListen(path(hirsel_bundled::OPERATOR_SOCKET)),
    ]);
    crate::launcher::run(
        compiler,
        Request {
            command: invocation.command,
            options,
            positional: None,
            arguments: Vec::new(),
            typed: Vec::new(),
        },
    )
}

/// The Foreign and Exec approvals requested by the submitted source or recipe, sorted and unique.
struct Approvals {
    foreign: Vec<String>,
    exec: Vec<String>,
}

/// A grant the recipe binds that its declaration does not approve: the grant line and the
/// `program.grants` entry that approves it.
pub(super) struct Unapproved {
    grant: String,
    entry: String,
}

impl Approvals {
    fn check(&self, recipe: &Recipe) -> Option<Unapproved> {
        let foreign: BTreeSet<String> = self.foreign.iter().cloned().collect();
        if let Some(interface) = unapproved_foreign(recipe, &foreign) {
            return Some(Unapproved {
                grant: format!("Foreign={interface}"),
                entry: format!("Foreign({})", hirsel_config_schema::quote(interface)),
            });
        }
        let exec = self.exec.iter().cloned().collect();
        let request = hirsel_core_driver::exec_launch::unapproved(recipe, &exec)?;
        let (file, names) = request.split_once(' ').unwrap_or((&request, ""));
        let profiles: Vec<String> = names
            .split(',')
            .filter(|name| !name.is_empty())
            .map(hirsel_config_schema::quote)
            .collect();
        Some(Unapproved {
            entry: format!(
                "Exec(policy: {}, profiles: [{}])",
                hirsel_config_schema::quote(file),
                profiles.join(", ")
            ),
            grant: format!("Exec={request}"),
        })
    }
}

fn approvals(grants: hirsel_pkg::package_dir::Grants) -> Approvals {
    let exec: BTreeSet<String> = grants
        .exec
        .iter()
        .map(|binding| binding.request.text())
        .collect();
    Approvals {
        foreign: grants.foreign.into_iter().collect(),
        exec: exec.into_iter().collect(),
    }
}

/// The recipe a deploy or registration uploads from the operator's code store.
struct Upload {
    store: CodeStore,
    root: ContentHash,
    recipe: Recipe,
    limits: hirsel_core_driver::code_admission::AdmissionLimits,
}

impl Upload {
    fn open(
        root: Option<&str>,
        store: Option<PathBuf>,
        bounds: &operator::Bounds,
    ) -> Result<Self, Error> {
        let root = parse_root(root.ok_or("expected a recipe hash")?)?;
        let store = CodeStore::new(store.ok_or("requires --code-store DIR")?);
        let limits = bounds.admission()?;
        let recipe = hirsel_core_driver::code_admission::read_stored_recipe(&store, root, &limits)?;
        Ok(Self {
            store,
            root,
            recipe,
            limits,
        })
    }
}

fn request_id(text: Option<String>) -> Result<Vec<u8>, Error> {
    match text {
        Some(text) => hex::decode(&text)
            .filter(|d| d.len() == 16)
            .ok_or_else(|| "--request-id takes 32 hex digits".into()),
        None => {
            let mut d = vec![0; 16];
            std::fs::File::open("/dev/urandom")?.read_exact(&mut d)?;
            Ok(d)
        }
    }
}

impl From<Class> for hirsel_envelope::RefusalCode {
    fn from(class: Class) -> Self {
        use hirsel_envelope::RefusalCode as R;
        match class {
            Class::Protocol => R::Protocol,
            Class::Denied => R::Denied,
            Class::UnknownRequest => R::UnknownRequest,
            Class::UnknownGroup => R::UnknownGroup,
            Class::UnknownActivation => R::UnknownActivation,
            Class::InvalidRetention => R::InvalidRetention,
            Class::RegistrationMismatch => R::RegistrationMismatch,
            Class::BucketRequired => R::BucketRequired,
            Class::LifecycleUnknown => R::LifecycleUnknown,
            Class::LifecycleMatch => R::LifecycleMatch,
            Class::LifecycleDenied => R::LifecycleDenied,
            Class::LifecycleOwnerMissing => R::LifecycleOwnerMissing,
            Class::LifecycleOwnerUnexpected => R::LifecycleOwnerUnexpected,
            Class::Conflict => R::Conflict,
            Class::Busy => R::Busy,
            Class::Full => R::Full,
            Class::Invalid => R::InvalidInput,
            Class::Unassembled => R::Unassembled,
            Class::Store => R::Store,
            Class::Uncompiled => R::Uncompiled,
            Class::NotInstalledAfterRecovery => R::NotInstalledAfterRecovery,
            Class::Exhausted => R::Exhausted,
            Class::Red => R::Red,
        }
    }
}

fn class_name(class: Class) -> &'static str {
    hirsel_envelope::RefusalCode::from(class).as_str()
}

fn report_json(report: &Report) -> serde_json::Value {
    let pause = match &report.pause {
        Pause::NotStarted => serde_json::json!({"state": "not started"}),
        Pause::AwaitWrite => serde_json::json!({"state": "awaiting a write"}),
        Pause::Measured(ns) => serde_json::json!({"state": "measured", "ns": ns.to_string()}),
        Pause::MeasurementLost => serde_json::json!({"state": "measurement lost"}),
        Pause::StartFailed(why) => serde_json::json!({"state": "start failed", "detail": why}),
    };
    serde_json::json!({
        "fetch_ns": report.fetch_ns.map(|v| v.to_string()),
        "assemble_ns": report.assemble_ns.map(|v| v.to_string()),
        "pause": pause,
        "preview": preview_json(&report.preview),
    })
}

fn attempt_hex(a: &Attempt) -> String {
    hex::encode(&a.bytes())
}

pub(super) fn principal_json(principal: &operator::Principal) -> serde_json::Value {
    match principal {
        operator::Principal::Uid(uid) => serde_json::json!({"uid": uid}),
        operator::Principal::Key(key) => serde_json::json!({"key": hex::encode(key)}),
        operator::Principal::HubClass(hub, param) => {
            serde_json::json!({"hub": hub, "param": param})
        }
    }
}

fn state_json(
    d: &[u8],
    principal: &operator::Principal,
    group: &Group,
    phase: &Phase,
) -> serde_json::Value {
    let mut out = serde_json::json!({
        "request": hex::encode(d),
        "principal": principal_json(principal),
        "group": group.name,
        "incarnation": group.incarnation.to_string(),
    });
    let fields = match phase {
        Phase::AwaitInput(a) => {
            serde_json::json!({"phase": "awaiting input", "attempt": attempt_hex(a)})
        }
        Phase::Admitting(a) => serde_json::json!({"phase": "admitting", "attempt": attempt_hex(a)}),
        Phase::AwaitConfirm(a) => {
            serde_json::json!({"phase": "awaiting confirmation", "attempt": attempt_hex(a)})
        }
        Phase::Assembling(a) => {
            serde_json::json!({"phase": "assembling", "attempt": attempt_hex(a)})
        }
        Phase::Preparing(a) => serde_json::json!({"phase": "preparing", "attempt": attempt_hex(a)}),
        Phase::Pending(a, v) => {
            serde_json::json!({"phase": "pending", "attempt": attempt_hex(a), "activation": v.to_string()})
        }
        Phase::Undecided(a, v, why) => {
            serde_json::json!({"phase": "reconciling", "attempt": attempt_hex(a), "activation": v.to_string(), "reason": why})
        }
        Phase::Installed(v, assembly, report) => serde_json::json!({
            "phase": "installed", "activation": v.to_string(), "assembly": hex::encode(assembly), "report": report_json(report),
        }),
        Phase::AwaitStore(_) => serde_json::json!({"phase":"awaiting child acceptance"}),
        Phase::Retiring => serde_json::json!({"phase":"retiring"}),
        Phase::Retired => serde_json::json!({"phase":"retired"}),
        Phase::Failed(class, detail, report) => serde_json::json!({
            "phase": "failed", "class": class_name(*class), "detail": detail, "report": report_json(report),
        }),
        Phase::AwaitDecision(decision) => {
            serde_json::json!({"phase": "awaiting a decision", "decision": decision_json(decision)})
        }
    };
    for (key, value) in fields.as_object().unwrap() {
        out[key] = value.clone();
    }
    out
}

/// Where a recording's pin stands.
enum Pin {
    Found(ContentHash),
    Gone,
    /// The host holds its state but did not answer; the same replay may succeed later.
    Unavailable(String),
}

/// Ask the running host, or with none, read the catalog offline under both locks.
pub(crate) fn recording_assembly(state: &Path, id: [u8; 16]) -> Result<ContentHash, Error> {
    match resolve_pin(state, id)? {
        Pin::Found(assembly) => Ok(assembly),
        Pin::Gone => {
            Err(io::Error::new(io::ErrorKind::NotFound, "recording pin is unavailable").into())
        }
        Pin::Unavailable(reason) => Err(io::Error::other(reason).into()),
    }
}

fn resolve_pin(state: &Path, id: [u8; 16]) -> Result<Pin, Error> {
    match operator::connect(state) {
        Ok(mut connection) => {
            connection.set_read_timeout(Some(PIN_WAIT))?;
            connection.send(&Ask::Resolve(id.to_vec()))?;
            return match connection.recv() {
                Ok(Some(Answer::Pin(operator::Resolved::Found(assembly)))) => {
                    Ok(Pin::Found(ContentHash(
                        assembly
                            .try_into()
                            .map_err(|_| "pin names a malformed assembly")?,
                    )))
                }
                Ok(Some(Answer::Pin(operator::Resolved::Gone))) => Ok(Pin::Gone),
                Ok(Some(Answer::Error(class, detail))) => Err(format!(
                    "the host could not read the pin: {}: {detail}",
                    class_name(class)
                )
                .into()),
                Ok(Some(other)) => Err(format!("unexpected reply {other:?}").into()),
                Ok(None) => Ok(Pin::Unavailable("the host closed the connection".into())),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    Ok(Pin::Unavailable("the host did not answer".into()))
                }
                Err(error) => Err(error.into()),
            };
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error.into()),
    }
    // No host listens. Hold the launcher lock, so none starts, and the catalog's LOCK, so no
    // writer runs, while the reader replays the journal (STORE-SPEC §11.19).
    let held = |path: PathBuf| -> Result<Option<std::fs::File>, Error> {
        let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    };
    let Some(_launcher) = held(state.join("launcher.lock"))? else {
        return Ok(Pin::Unavailable(
            "another launcher holds the state directory".into(),
        ));
    };
    let Some(_catalog) = held(state.join("catalog").join("LOCK"))? else {
        return Ok(Pin::Unavailable("a writer holds the catalog".into()));
    };
    let reader = installed("pin_reader")?;
    let mut command = crate::child_env::command(&reader, crate::child_env::Kind::Helper);
    hirsel_launch::services(&reader)?.direct(&mut command)?;
    let output = command.arg(hex::encode(&id)).current_dir(state).output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(format!(
            "the pin reader failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    match text.trim_end().split_once(' ') {
        _ if text == "gone\n" => Ok(Pin::Gone),
        Some(("found", assembly)) => Ok(Pin::Found(parse_root(assembly)?)),
        _ => Err(format!("the pin reader printed {text:?}").into()),
    }
}

struct Replay {
    state: Option<PathBuf>,
    tape: PathBuf,
    diagnose: bool,
    unit: Option<String>,
    outputs: Option<PathBuf>,
    telemetry: bool,
}

impl Replay {
    fn read(invocation: Request<CompilerOption>) -> Result<Self, Error> {
        if invocation.positional.is_some() || !invocation.arguments.is_empty() {
            return Err(
                "host recording replay takes its program and arguments from the pin".into(),
            );
        }
        let (mut state, mut tape, mut diagnose, mut unit) = (None, None, false, None);
        let mut outputs = None;
        let mut telemetry = false;
        use CompilerOption as O;
        for option in invocation.options {
            match option {
                O::Json => (),
                O::HostState(value) => state = Some(PathBuf::from(value)),
                O::Tape(value) => tape = Some(PathBuf::from(value)),
                O::Diagnose => diagnose = true,
                O::ReplayOutputs(value) => outputs = Some(PathBuf::from(value)),
                O::ReplayTelemetry => telemetry = true,
                O::ReplayUnit(value) => unit = Some(value),
                _ => return Err("unexpected option for host recording replay".into()),
            }
        }
        Ok(Self {
            state,
            tape: tape.ok_or("replay requires --tape TAPE")?,
            diagnose,
            unit,
            outputs,
            telemetry,
        })
    }
}

/// Run a recording's retained image, or replay one unit's stream alone.
pub(crate) fn replay(invocation: Request<CompilerOption>) -> Result<i32, Error> {
    use finite::{Envelope, Failure};
    use serde_json::json;
    let machine = invocation.options.contains(&CompilerOption::Json);
    let mut env = Envelope::read("tape replay");
    env.contract = finite::ContractMode::Execute;
    let action = || -> Result<(), Failure> {
        let Replay {
            state,
            tape,
            diagnose,
            unit,
            outputs,
            telemetry,
        } = Replay::read(invocation).map_err(|e| Failure::input("arguments", e))?;
        let tape = tape.canonicalize().map_err(|e| Failure::input("tape", e))?;
        let state =
            state.ok_or_else(|| Failure::input("state", "select the host's state directory"))?;
        let (tape_id, launch) = crate::tape_cli::run_route(&tape)
            .map_err(|e| Failure::negative(finite::RefusalCode::TapeUnreadable, &e.to_string()))?;
        let gone = || {
            Failure::negative(
                finite::RefusalCode::ImageGone,
                "the recording's retained image is unavailable",
            )
        };
        let assembly = match resolve_pin(&state, tape_id)
            .map_err(|e| Failure::blocked(finite::RefusalCode::PinUnavailable, &e.to_string()))?
        {
            Pin::Found(assembly) => assembly,
            Pin::Gone => return Err(gone()),
            Pin::Unavailable(why) => {
                return Err(Failure::blocked(finite::RefusalCode::PinUnavailable, &why));
            }
        };
        let objects = crate::launcher::objects::Records::read_only(&state.join("objects"))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    gone()
                } else {
                    Failure::io(e)
                }
            })?;
        let image = match pinned_image(&state, &objects, assembly, &launch) {
            Ok(Some(file)) => file,
            Ok(None) => return Err(Failure::input("image", "the pinned recipe refuses replay")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(gone()),
            Err(error) => return Err(Failure::input("image", error)),
        };
        let image = if telemetry {
            use std::os::fd::AsFd;
            crate::tape_cli::telemetry::above_sink(image.as_fd())
                .map_err(Failure::io)?
                .into()
        } else {
            image
        };
        let mut command = crate::child_env::command(
            hirsel_host_tools::fd_path(&image).map_err(Failure::io)?,
            crate::child_env::Kind::Inspection,
        );
        command
            .arg("--hirsel-replay-recording")
            .arg(if diagnose { "diagnose" } else { "same" })
            .arg(&tape)
            .args(unit);
        if telemetry {
            command.stdout(std::process::Stdio::null());
            env.set_result(json!({"assembly":assembly.to_string()}));
            return crate::tape_cli::verdict::execute(
                &mut command,
                outputs.as_deref(),
                Some(&tape),
                !diagnose,
                &mut env,
            )
            .map_err(Failure::io);
        }
        if machine {
            command.stdout(std::process::Stdio::null());
        }
        let status = crate::tape_cli::outputs::execute(&mut command, outputs.as_deref())
            .map_err(|e| Failure::input("execution", e))?;
        use std::os::unix::process::ExitStatusExt;
        env.set_result(json!({"assembly":assembly.to_string(),"guest":{"exit":status.code(),"signal":status.signal()}}));
        if !status.success() {
            return Err(Failure::negative(
                finite::RefusalCode::ReplayRefused,
                "the pinned image did not seal the replay",
            ));
        }
        env.set_outcome("Sealed", finite::Effect::None);
        Ok(())
    };
    if let Err(error) = action() {
        env.fail(error);
    }
    if !machine && env.exit == 0 && env.result_ref().get("telemetry").is_none() {
        println!("Sealed");
        Ok(0)
    } else {
        Ok(env.render(machine))
    }
}

fn pinned_image(
    state: &Path,
    objects: &crate::launcher::objects::Records,
    pinned: ContentHash,
    launch: &[u8],
) -> io::Result<Option<std::fs::File>> {
    let assembly = objects.assembly(pinned)?;
    if !assembly.recording {
        return Ok(None);
    }
    let recipe = assembly.read_recipe(&CodeStore::new(state.join("code")))?;
    if let Some(reason) = hirsel_core_driver::reachability::foreign_recording_refusal(&recipe) {
        eprintln!("replay: refused: {reason}");
        return Ok(None);
    }
    check_pin_digest(launch_digest(launch), assembly.digest)?;
    objects.open_image(assembly.digest).map(Some)
}

fn check_pin_digest(recorded: Option<ContentHash>, pinned: ContentHash) -> io::Result<()> {
    if recorded == Some(pinned) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "recording image differs from its pin",
        ))
    }
}

fn launch_digest(snapshot: &[u8]) -> Option<ContentHash> {
    let mut cursor = hirsel_tape_format::Cursor::new(snapshot);
    for _ in 0..cursor.varint().ok()? {
        cursor.bytes().ok()?;
    }
    Some(ContentHash(cursor.bytes().ok()?.try_into().ok()?))
}
