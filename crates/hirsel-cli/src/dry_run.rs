//! Run a release on a store and print its report: `hirsel store rehearse` and
//! `hirsel store verify --release` on an isolated image of the store,
//! `hirsel store repair --release` on the store itself (STORE-SPEC §15.6).

use hirsel_cli_args::{Request, StoreOption as Opt};
use hirsel_core_driver::native_entry::launch_config;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
};

type Error = Box<dyn std::error::Error>;

/// Exit status for a store held by a running writer, as `store backup` uses.
const HELD: i32 = 75;
const NOT_A_PLACE: i32 = 104;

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
    // These markers are the installed release protocol. Public command names can change independently.
    let (flag, header, usage): (&str, &[u8], &str) = match name {
        "store rehearse" => (
            "--hirsel-dry-run",
            b"hirsel dry-run\n",
            "store rehearse DIR --release EXE",
        ),
        "store verify" => (
            "--hirsel-store-verify",
            b"hirsel store verify\n",
            "store verify DIR --release EXE",
        ),
        _ => (
            "--hirsel-store-repair",
            b"hirsel store repair\n",
            "store repair DIR --release EXE",
        ),
    };
    let (mut executable, store) = (None, invocation.positional.map(PathBuf::from));
    for option in invocation.options {
        let (destination, value) = match option {
            Opt::Json => continue,
            Opt::StoreRelease(value) => (&mut executable, value),
            _ => return Err(format!("usage: hirsel {usage}").into()),
        };
        if destination.is_some() {
            return Err(format!("usage: hirsel {usage}").into());
        }
        *destination = Some(PathBuf::from(value));
    }
    let (Some(executable), Some(store)) = (executable, store) else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    if name != "store rehearse" && !invocation.arguments.is_empty() {
        return Err(format!("usage: hirsel {usage}").into());
    }
    let executable = std::path::absolute(executable)?;
    let file = open_executable(&executable)?;
    if !file.metadata()?.is_file() || !launch_config::is_place(&file) {
        eprintln!("hirsel: {} is not a place", executable.display());
        return Ok(NOT_A_PLACE);
    }
    // A dry run and a verify read a clone and never write the store. A repair
    // writes it in place, so it needs the store stopped.
    let image = tempfile::tempdir()?;
    let target = if name == "store repair" {
        match unheld(&store)? {
            true => std::path::absolute(&store)?,
            false => {
                eprintln!("hirsel store: the store is held by a writer");
                return Ok(HELD);
            }
        }
    } else {
        if !copy_store(&store, image.path())? {
            eprintln!("hirsel store: the store is held by a writer");
            return Ok(HELD);
        }
        std::path::absolute(image.path())?
    };

    let mut report = tempfile::tempfile()?;
    let status = hirsel_host_tools::release_command(&file, &executable)
        .arg(flag)
        .arg(target)
        .args(invocation.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(report.try_clone()?))
        .env_remove("LISTEN_PID")
        .env_remove("LISTEN_FDS")
        .env_remove("LISTEN_FDNAMES")
        .env_remove("LISTEN_PIDFDID")
        .status()?;
    report.rewind()?;
    let mut seen = vec![0; header.len()];
    if report.read_exact(&mut seen).is_ok() && seen == header {
        if let Some(env) = machine {
            let mut text = String::new();
            report.read_to_string(&mut text)?;
            env.result = serde_json::json!({"report": text});
        } else {
            io::copy(&mut report, &mut io::stdout().lock())?;
        }
    } else if status.success() {
        return Err(format!("the executable did not report a {name}").into());
    }
    Ok(status.code().unwrap_or(1))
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
