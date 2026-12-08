//! Desk replay uses the installed recording image or a checked candidate
//! package. The operator tape supplies every guest input on either route.
use super::{Pin, check_pin_digest, pinned_image, resolve_pin};
use crate::launcher::objects::Records;
use crate::tape_cli;
use hirsel_cli_args::{CompilerOption as O, ReplayExport, Request};
use hirsel_cli_output::{
    ContractMode, Effect, Envelope, ExitClass, Failure, RefusalCode, RetryPolicy,
};
use hirsel_core_ids::ContentHash;
use hirsel_tape_format::{Header, ReadError, Stop};
use serde_json::{Value, json};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn replay(req: Request<O>) -> i32 {
    let machine = req.options.contains(&O::Json);
    let mut env = Envelope::read("tape replay");
    env.contract = ContractMode::Execute;
    if let Err(error) = run(req, &mut env) {
        env.fail(error);
    }
    env.render(machine)
}

fn run(mut req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let file = req
        .positional
        .ok_or_else(|| Failure::input("file", "select a tape file"))?;
    if !req.arguments.is_empty() {
        return Err(Failure::input(
            "arguments",
            "replay takes its arguments from the tape",
        ));
    }
    let outputs = ReplayExport::take(&mut req.options).map_err(|e| Failure::input("outputs", e))?;
    let mut candidate = None;
    let mut state = None;
    let mut entry = None;
    let mut telemetry = false;
    let mut build = Vec::new();
    for option in req.options {
        match option {
            O::Candidate(path) => candidate = Some(path),
            O::HostState(path) => state = Some(PathBuf::from(path)),
            O::Entry(name) => entry = Some(name),
            O::ReplayTelemetry => telemetry = true,
            O::Json => (),
            O::Libraries(v) => build.extend(["--libraries".into(), v]),
            O::Store(v) => build.extend(["--store".into(), v]),
            O::Runtime(v) => build.extend(["--runtime".into(), v]),
            O::Cc(v) => build.extend(["--cc".into(), v]),
            O::Backend(v) => build.extend(["--backend".into(), v]),
            O::SourceCore => build.push("--source-core".into()),
            O::SourceStd => build.push("--source-std".into()),
            O::Release => build.push("--release".into()),
            _ => {
                return Err(Failure::input(
                    "arguments",
                    "unexpected option for desk replay",
                ));
            }
        }
    }
    if candidate.is_some() && state.is_some() || candidate.is_none() && !build.is_empty() {
        return Err(Failure::input(
            "arguments",
            "select the recorded release or a candidate build",
        ));
    }
    let private = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(Failure::io)?;
    let (tape, pin) = tape_cli::portable::open(Path::new(&file), private.path())
        .map_err(|e| Failure::negative(RefusalCode::TapeUnreadable, &e.to_string()))?;
    let header = match tape_cli::checked_header(&tape) {
        Ok(header) if matches!(header.kind, hirsel_tape_format::TapeKind::Run(_)) => header,
        Ok(_) => {
            return Err(Failure::negative(
                RefusalCode::TapeKind,
                "desk replay requires a run tape",
            ));
        }
        Err(ReadError::Source(error)) => return Err(Failure::io(error)),
        Err(ReadError::Format(stop)) => {
            let verdict = match stop {
                Stop::Damaged(block) => json!({"kind":"Damaged","block":block.to_string()}),
                Stop::Truncated | Stop::Missing => {
                    json!({"kind":"Truncated","unit":"root","record":"0"})
                }
                Stop::Corrupt => json!({"kind":"Corrupt","unit":"root","record":"0"}),
                Stop::UnsupportedFormat(version) => {
                    json!({"kind":"Refused","reason":"format","version":version})
                }
            };
            let exit_class = if matches!(stop, Stop::UnsupportedFormat(_)) {
                ExitClass::Invalid
            } else {
                ExitClass::Negative
            };
            let kind = verdict["kind"].as_str().unwrap_or("Refused").to_owned();
            env.set_result(json!({"verdict":verdict}));
            env.fail(Failure::new(
                RefusalCode::TapeUnreadable,
                exit_class,
                format!("tape format error ({kind})"),
                RetryPolicy::None,
                None,
            ));
            env.set_outcome(kind, Effect::None);
            return Ok(());
        }
    };
    let telemetry = telemetry.then(|| Path::new(&file));
    if let Some(candidate) = candidate {
        if Path::new(&candidate).is_file() {
            if entry.is_some() || !build.is_empty() {
                return Err(Failure::input(
                    "arguments",
                    "a built candidate image takes no entry or build options",
                ));
            }
            let candidate = std::fs::canonicalize(candidate).map_err(Failure::io)?;
            return image(&candidate, &tape, &header, outputs.as_ref(), telemetry, env);
        }
        let name = String::from_utf8(header.identity)
            .map_err(|_| Failure::input("entry", "invalid recorded entry"))?;
        return compare(
            &candidate,
            entry.as_deref().unwrap_or(&name),
            &tape,
            private.path(),
            build,
            outputs.as_ref(),
            telemetry,
            env,
        );
    }
    recorded(
        state,
        entry,
        &tape,
        &header,
        pin,
        outputs.as_ref(),
        telemetry,
        env,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "candidate build and replay options"
)]
fn compare(
    candidate: &str,
    entry: &str,
    tape: &Path,
    work: &Path,
    build: Vec<String>,
    outputs: Option<&ReplayExport>,
    telemetry: Option<&Path>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let candidate = std::fs::canonicalize(candidate).map_err(Failure::io)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "runs this toolchain's own CLI in the operator's session, which holds the tape key"
    )]
    let mut command = Command::new(hirsel_host_tools::compiler_executable().map_err(Failure::io)?);
    command
        .args(["tape", "replay"])
        .arg(candidate)
        .arg("--tape")
        .arg(tape)
        .arg("--entry")
        .arg(entry)
        .args(["--diagnose", "--json", "-o"])
        .arg(work.join("program"))
        .args(build);
    if let Some(export) = outputs {
        command
            .arg("--outputs")
            .arg(&export.directory)
            .arg("--outputs-max-bytes")
            .arg(export.limits.bytes.to_string())
            .arg("--outputs-max-files")
            .arg(export.limits.files.to_string());
    }
    if let Some(source) = telemetry {
        command.arg("--telemetry");
        if source != tape {
            let sidecar = tape_cli::telemetry::sidecar(source);
            let destination = tape_cli::telemetry::sidecar(tape);
            match std::fs::copy(sidecar, destination) {
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(Failure::io(error)),
            }
        }
    }
    // The compiler has no use for the transport key.
    let output = command
        .env_remove("HIRSEL_TAPE_KEY_FILE")
        .output()
        .map_err(Failure::io)?;
    io::Write::write_all(&mut hirsel_guard::output::stderr().lock(), &output.stderr)
        .map_err(Failure::io)?;
    let parsed: hirsel_envelope::Envelope<Value> =
        serde_json::from_slice(&output.stdout).map_err(|_| {
            Failure::negative(
                RefusalCode::BuildRefused,
                "the candidate compiler did not return a replay result",
            )
        })?;
    let Some(res) = parsed.result.as_ref() else {
        if let Some(error) = parsed.error {
            return Err(Failure::with_diagnostics(error, parsed.diagnostics));
        }
        return Err(Failure::negative(
            RefusalCode::BuildRefused,
            "the candidate did not build for replay",
        ));
    };
    let verdict = &res["verdict"];
    if verdict.is_null() {
        if let Some(error) = parsed.error {
            return Err(Failure::with_diagnostics(error, parsed.diagnostics));
        }
        return Err(Failure::negative(
            RefusalCode::BuildRefused,
            "the candidate did not build for replay",
        ));
    }
    let exit = output.status.code().ok_or_else(|| {
        Failure::negative(
            RefusalCode::ExecutionFailed,
            "candidate compiler terminated",
        )
    })?;
    let mut out_result = json!({"verdict":verdict});
    if let Some(units) = res.get("units") {
        out_result["units"] = units.clone();
    }
    if let Some(telemetry) = res.get("telemetry") {
        out_result["telemetry"] = telemetry.clone();
    }
    env.set_result(out_result);
    if exit != 0 {
        if let Some(error) = parsed.error {
            env.fail(Failure::with_diagnostics(error, parsed.diagnostics).with_exit(exit));
        } else {
            env.fail(
                Failure::new(
                    RefusalCode::ReplayRefused,
                    ExitClass::from_exit(exit),
                    "candidate replay did not seal",
                    RetryPolicy::None,
                    None,
                )
                .with_exit(exit),
            );
        }
    }
    env.outcome = parsed.outcome;
    Ok(())
}

/// Replay the tape on a built candidate image. The image must be a recording
/// build for the recorded target (PACK-10 `Mismatch(target)`); it replays with
/// across-revision admission, as a candidate package does.
fn image(
    candidate: &Path,
    tape: &Path,
    header: &Header,
    outputs: Option<&ReplayExport>,
    telemetry: Option<&Path>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    use hirsel_core_layout::{Arch, ObjectFormat, Target};
    use object::{Object, ObjectSymbol};
    let (launch, _, _) = hirsel_tape_format::launch::read_launch(&header.arg, header.revision)
        .map_err(|_| {
            Failure::negative(RefusalCode::TapeUnreadable, "corrupt run launch snapshot")
        })?;
    let recorded = Target::from_triple(launch.target()).ok_or_else(|| {
        Failure::negative(
            RefusalCode::TapeUnreadable,
            "the tape names no known target",
        )
    })?;
    let bytes = std::fs::read(candidate).map_err(Failure::io)?;
    let file = object::File::parse(bytes.as_slice())
        .map_err(|_| Failure::input("candidate", "the candidate is not a package or an image"))?;
    let format = match recorded.object_format() {
        ObjectFormat::Elf => object::BinaryFormat::Elf,
        ObjectFormat::MachO => object::BinaryFormat::MachO,
    };
    let arch = match recorded.arch() {
        Arch::X86_64 => object::Architecture::X86_64,
        Arch::Aarch64 => object::Architecture::Aarch64,
    };
    if file.format() != format || file.architecture() != arch {
        env.set_result(json!({"verdict":{"kind":"Refused","reason":"Mismatch(target)"}}));
        env.fail(Failure::input(
            "target",
            "candidate image target differs from recorded tape target",
        ));
        env.set_outcome("Refused", Effect::None);
        return Ok(());
    }
    let entry = format!("{}hirsel_core_os_run_recording", recorded.symbol_prefix());
    if !file
        .symbols()
        .any(|symbol| symbol.is_definition() && symbol.name() == Ok(entry.as_str()))
    {
        return Err(Failure::negative(
            RefusalCode::ReleaseMismatch,
            "the candidate image is not a recording build",
        ));
    }
    drop(file);
    drop(bytes);
    let mut command = crate::child_env::command(candidate, crate::child_env::Kind::Inspection);
    command
        .args(["--hirsel-replay-recording", "diagnose"])
        .arg(tape)
        .stdout(Stdio::null());
    tape_cli::verdict::execute(&mut command, outputs, telemetry, false, env).map_err(Failure::io)
}

fn store(state: Option<PathBuf>) -> Result<PathBuf, Failure> {
    state
        .or_else(|| std::env::var_os("HIRSEL_REPLAY_STATE").map(PathBuf::from))
        .ok_or_else(|| {
            Failure::negative(
                RefusalCode::RevisionUnknown,
                "select the retained release store with --state or HIRSEL_REPLAY_STATE",
            )
        })
}

fn host_pin(state: &Path, id: [u8; 16]) -> Result<ContentHash, Failure> {
    match resolve_pin(state, id)
        .map_err(|e| Failure::blocked(RefusalCode::PinUnavailable, &e.to_string()))?
    {
        Pin::Found(key) => Ok(key),
        Pin::Gone => Err(Failure::negative(
            RefusalCode::ImageGone,
            "the recording pin has expired",
        )),
        Pin::Unavailable(why) => Err(Failure::blocked(RefusalCode::PinUnavailable, &why)),
    }
}

fn release_route(header: &Header) -> Result<(Option<ContentHash>, bool), Failure> {
    let (launch, managed, _) =
        hirsel_tape_format::launch::read_launch(&header.arg, header.revision).map_err(|_| {
            Failure::negative(RefusalCode::TapeUnreadable, "corrupt run launch snapshot")
        })?;
    Ok((launch.digest().try_into().ok().map(ContentHash), managed))
}

pub fn export(source: &Path, destination: &Path, state: Option<PathBuf>) -> Result<(), Failure> {
    let mut source = std::fs::File::open(source).map_err(Failure::io)?;
    let mut prefix = Vec::new();
    let (_, header) = hirsel_tape_format::Blocks::open(|buf| {
        let n = tape_cli::read(&mut source, buf)?;
        prefix.extend_from_slice(&buf[..n]);
        Ok(n)
    })
    .map_err(|e| Failure::input("tape", tape_cli::block_error(e)))?;
    let route = matches!(header.kind, hirsel_tape_format::TapeKind::Run(_))
        .then(|| release_route(&header))
        .transpose()?;
    let pin = if state.is_some() || route.is_some_and(|(_, managed)| managed) {
        let (digest, _) =
            route.ok_or_else(|| Failure::input("state", "only a run recording has a host pin"))?;
        let state = store(state)?;
        let pin = host_pin(&state, header.tape_id)?;
        let objects = Records::read_only(&state.join("objects")).map_err(Failure::io)?;
        let assembly = objects.assembly(pin).map_err(Failure::io)?;
        if !assembly.recording {
            return Err(Failure::negative(
                RefusalCode::ReleaseMismatch,
                "the selected assembly refuses recording replay",
            ));
        }
        check_pin_digest(digest, assembly.digest)
            .map_err(|e| Failure::negative(RefusalCode::ReleaseMismatch, &e.to_string()))?;
        Some(pin)
    } else {
        None
    };
    tape_cli::portable::seal(prefix.as_slice().chain(source), destination, pin)
        .map_err(|e| Failure::input("export", e))
}

#[expect(
    clippy::too_many_arguments,
    reason = "pinned replay and output options"
)]
fn recorded(
    state: Option<PathBuf>,
    entry: Option<String>,
    tape: &Path,
    header: &Header,
    pin: Option<ContentHash>,
    outputs: Option<&ReplayExport>,
    telemetry: Option<&Path>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    if let Some(written) = entry {
        use hirsel_cli_output::definition_path;
        let recorded = std::str::from_utf8(&header.identity)
            .ok()
            .and_then(definition_path::parse);
        if definition_path::parse(&written).is_none_or(|path| Some(path) != recorded) {
            return Err(Failure::input(
                "entry",
                definition_path::refusal(&written, recorded),
            ));
        }
    }
    let state = store(state)?;
    crate::operator::check_state(&state).map_err(Failure::io)?;
    let unavailable = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound {
            Failure::negative(
                RefusalCode::RevisionUnknown,
                "the recorded release is unavailable",
            )
        } else {
            Failure::negative(RefusalCode::ReleaseMismatch, &e.to_string())
        }
    };
    let (digest, managed) = release_route(header)?;
    let objects = Records::read_only(&state.join("objects")).map_err(unavailable)?;
    let assembly = match pin {
        Some(key) => key,
        None if managed => host_pin(&state, header.tape_id)?,
        None => {
            let digest = digest.ok_or_else(|| {
                Failure::negative(
                    RefusalCode::RevisionUnknown,
                    "the tape has no recorded image digest",
                )
            })?;
            objects.for_image(digest).map_err(unavailable)?.identity
        }
    };
    let image = pinned_image(&state, &objects, assembly, &header.arg)
        .map_err(unavailable)?
        .ok_or_else(|| {
            Failure::negative(
                RefusalCode::ReleaseMismatch,
                "the selected assembly refuses recording replay",
            )
        })?;
    let image = if telemetry.is_some() {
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
        .args(["--hirsel-replay-recording", "same"])
        .arg(tape)
        .stdout(Stdio::null());
    env.set_result(json!({"assembly":assembly.to_string()}));
    tape_cli::verdict::execute(&mut command, outputs, telemetry, true, env).map_err(Failure::io)
}
