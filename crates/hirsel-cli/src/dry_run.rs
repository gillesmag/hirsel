//! Run a release on a store and print its report: `hirsel store rehearse` and
//! `hirsel store verify --release` on an isolated image of the store,
//! `hirsel store repair --release` on the store itself (STORE-SPEC §15.6).
//! `hirsel store snapshot` writes a catalog snapshot of a store image or of
//! the release's own schema, and `hirsel store rehearse --snapshot` plans
//! against one (STORE-SPEC §1.2 "The catalog snapshot").

use hirsel_cli_args::{Request, StoreOption as Opt};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
};

type Error = Box<dyn std::error::Error>;

/// Exit status for a store held by a running writer, as `store backup` uses.
const HELD: i32 = hirsel_cli_args::Exit::Blocked.code();
pub(in crate::request) const NOT_A_PLACE: i32 = hirsel_cli_args::Exit::NotAPlace.code();

pub(in crate::request) fn run(invocation: Request<Opt>) -> Result<i32, Error> {
    let name = invocation.command.name;
    let machine = invocation.options.contains(&Opt::Json);
    let mut env = crate::operator_cli::finite::Envelope::read(name);
    env.contract = "execute";
    let result = execute(invocation, machine.then_some(&mut env));
    if !machine {
        return result;
    }
    use crate::operator_cli::finite::Failure;
    match result {
        Ok(0) => (),
        Ok(75) => env.fail(Failure::blocked("Held", "the store is held by a writer")),
        Ok(NOT_A_PLACE) => env.fail(Failure::input("release", "the executable is not a Place")),
        Ok(_) => env.fail(Failure::negative(
            "CheckFailed",
            "the release reported a failed check",
        )),
        Err(error) => env.fail(Failure::input("arguments", error)),
    }
    Ok(env.render(true))
}

fn execute(
    invocation: Request<Opt>,
    machine: Option<&mut crate::operator_cli::finite::Envelope<'_>>,
) -> Result<i32, Error> {
    let name = invocation.command.name;
    let usage = match name {
        "store rehearse" => "store rehearse DIR|--hold CHILD|--snapshot FILE --release EXE",
        "store snapshot" => {
            "store snapshot [DIR] --release EXE -o FILE | store snapshot --state DIR --group NAME -o FILE"
        }
        "store verify" => "store verify DIR --release EXE",
        _ => "store repair DIR --release EXE",
    };
    let usage_error = || -> Error { format!("usage: hirsel {usage}").into() };
    let (mut executable, mut snapshot, mut output) = (None, None, None);
    let (mut state, mut group, mut hold) = (None, None, None);
    let store = invocation.positional.map(PathBuf::from);
    for option in invocation.options {
        let (destination, value) = match option {
            Opt::Json => continue,
            Opt::StoreRelease(value) => (&mut executable, value),
            Opt::StoreSnapshot(value) => (&mut snapshot, value),
            Opt::StoreHold(value) => (&mut hold, value),
            Opt::Output(value) => (&mut output, value),
            Opt::HostState(value) => (&mut state, value),
            Opt::GroupName(value) => (&mut group, value),
            _ => return Err(usage_error()),
        };
        if destination.is_some() {
            return Err(usage_error());
        }
        *destination = Some(PathBuf::from(value));
    }
    if hold.is_some()
        && (name != "store rehearse"
            || store.is_some()
            || snapshot.is_some()
            || output.is_some()
            || state.is_some()
            || group.is_some())
    {
        return Err(usage_error());
    }
    if state.is_some() || group.is_some() {
        // A served group's snapshot, taken by its serving place over the host's operator socket.
        return match (name, &store, executable, snapshot, state, group, output) {
            ("store snapshot", None, None, None, Some(state), Some(group), Some(output))
                if invocation.arguments.is_empty() =>
            {
                let group = group.to_str().ok_or_else(usage_error)?;
                super::store_cli::online_snapshot(&state, group, &output)
            }
            _ => Err(usage_error()),
        };
    }
    let Some(executable) = executable else {
        return Err(usage_error());
    };
    // These markers are the installed release protocol. Public command names can change independently.
    let (flag, header): (&str, &[u8]) = match (name, &store, &snapshot, &output) {
        ("store rehearse", _, None, None) if store.is_some() || hold.is_some() => {
            ("--hirsel-dry-run", b"hirsel dry-run\n")
        }
        ("store rehearse", None, Some(_), None) => {
            ("--hirsel-snapshot-dry-run", b"hirsel dry-run\n")
        }
        ("store snapshot", Some(_), None, Some(_)) => {
            ("--hirsel-store-snapshot", b"hirsel store snapshot\n")
        }
        ("store snapshot", None, None, Some(_)) => {
            ("--hirsel-release-snapshot", b"hirsel store snapshot\n")
        }
        ("store verify", Some(_), None, None) => {
            ("--hirsel-store-verify", b"hirsel store verify\n")
        }
        ("store repair", Some(_), None, None) => {
            ("--hirsel-store-repair", b"hirsel store repair\n")
        }
        _ => return Err(usage_error()),
    };
    if name != "store rehearse" && !invocation.arguments.is_empty() {
        return Err(usage_error());
    }
    let executable = std::path::absolute(executable)?;
    let Some(file) = place(&executable)? else {
        eprintln!("hirsel: {} is not a place", executable.display());
        return Ok(NOT_A_PLACE);
    };
    // A dry run, a verify and a store snapshot read a clone and never write
    // the store. A repair writes it in place, so it needs the store stopped.
    // A release snapshot runs on an empty directory, and a snapshot dry run on
    // one that holds only the snapshot as `catalog.snapshot`.
    let image = tempfile::tempdir()?;
    let target = match (&store, &snapshot) {
        (Some(store), _) if name == "store repair" => match unheld(store)? {
            true => std::path::absolute(store)?,
            false => {
                eprintln!("hirsel store: the store is held by a writer");
                return Ok(HELD);
            }
        },
        (Some(store), _) => {
            if !copy_store(store, image.path())? {
                eprintln!("hirsel store: the store is held by a writer");
                return Ok(HELD);
            }
            std::path::absolute(image.path())?
        }
        (None, Some(snapshot)) => {
            fs::copy(snapshot, image.path().join("catalog.snapshot"))?;
            std::path::absolute(image.path())?
        }
        (None, None) => {
            if let Some(hold) = &hold {
                let child = hold.to_str().ok_or_else(usage_error)?;
                crate::operator_cli::preview_mount::rehearsal_image(
                    child,
                    &File::open(image.path())?,
                )?;
            }
            std::path::absolute(image.path())?
        }
    };

    let (status, report) = operate(
        &file,
        &executable,
        flag,
        header,
        &target,
        invocation.arguments,
    )?;
    match report {
        Some(mut report) => {
            if let Some(output) = &output {
                if status.success() {
                    io::copy(&mut report, &mut File::create(output)?)?;
                }
            } else if let Some(env) = machine {
                let mut text = String::new();
                report.read_to_string(&mut text)?;
                env.result = serde_json::json!({"report": text});
            } else {
                io::copy(&mut report, &mut hirsel_guard::output::stdout().lock())?;
            }
        }
        None if status.success() => {
            return Err(format!("the executable did not report a {name}").into());
        }
        None => (),
    }
    Ok(status.code().unwrap_or(1))
}

/// The executable at `path`, an absolute path, when it is a Place.
pub(in crate::request) fn place(path: &Path) -> Result<Option<File>, Error> {
    let file = open_executable(path)?;
    Ok((file.metadata()?.is_file() && hirsel_launch::is_place(&file)).then_some(file))
}

/// Runs the Place `executable` with one store operation `flag` on the
/// directory `target`. Returns its exit status and what it printed after
/// `header`, positioned there, or None when it printed another first line.
pub(in crate::request) fn operate(
    file: &File,
    executable: &Path,
    flag: &str,
    header: &[u8],
    target: &Path,
    arguments: Vec<String>,
) -> Result<(std::process::ExitStatus, Option<File>), Error> {
    let mut report = tempfile::tempfile()?;
    let status = hirsel_host_tools::release_command(file, executable)
        .arg(flag)
        .arg(target)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(report.try_clone()?))
        .env_remove("LISTEN_PID")
        .env_remove("LISTEN_FDS")
        .env_remove("LISTEN_FDNAMES")
        .env_remove("LISTEN_PIDFDID")
        .status()?;
    report.rewind()?;
    let mut seen = vec![0; header.len()];
    let reported = report.read_exact(&mut seen).is_ok() && seen == header;
    Ok((status, reported.then_some(report)))
}

fn open_executable(path: &Path) -> Result<File, Error> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?)
}

fn open_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Whether no writer holds the store's LOCK. An ordinary writer holds it for
/// its whole open; the shared lock taken here is released on return.
fn unheld(source: &Path) -> Result<bool, Error> {
    let lock = open_file(&source.join("LOCK"))?;
    match lock.try_lock_shared() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Clones the store into `image`, holding its LOCK shared so that no writer
/// opens it meanwhile. False when a writer holds it: a consistent manifest,
/// packs and journal need the writer gone.
pub(in crate::request) fn copy_store(source: &Path, image: &Path) -> Result<bool, Error> {
    let lock = open_file(&source.join("LOCK"))?;
    match lock.try_lock_shared() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(false),
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(
                format!("unexpected entry in the store: {}", entry.path().display()).into(),
            );
        }
        let mut from = open_file(&entry.path())?;
        hirsel_host_tools::clone_file(&mut from, &image.join(entry.file_name()))?;
    }
    Ok(true)
}
