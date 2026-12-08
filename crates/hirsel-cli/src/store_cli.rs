//! `hirsel store backup DIR TARGET --custody C`,
//! `hirsel store backup --state DIR --group NAME TARGET [--custody C]`,
//! `hirsel store repair DIR --from SRC --custody C [--pointer POINTER]`,
//! `hirsel store custody-init`, `hirsel store custody-recipient`, and `hirsel store verify DIR`
//! (STORE-SPEC §15.4, §15.6). Online backup routes through the running host's `STATE/operator.sock`
//! so the serving place captures without stopping, then the CLI seals the capture into `TARGET`
//! via `libexec/hirsel/store_seal`, advances the custody anchor, and deletes the capture.

use super::dry_run::copy_store;
use crate::host::wsl_storage;
use crate::launcher::session::Group;
use crate::operator::{self, Answer, Ask, Class};
use hirsel_cli_args::{Request, StoreOption as Opt};
use hirsel_cli_launcher::operator_cli::store_custody;
use hirsel_core_ids::hex;
use rustix::fs::Dir;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

type Error = Box<dyn std::error::Error>;

const UNAVAILABLE: i32 = 75;

fn open_dir(path: impl AsRef<Path>) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
}

fn backup_target(to: &Path) -> io::Result<File> {
    wsl_storage::reject_destination(to, "Store backup target")?;
    match fs::create_dir(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let target = open_dir(to)?;
    wsl_storage::reject_opened(to, "Store backup target", &target)?;
    Ok(target)
}

fn dir_is_empty(dir: &File) -> io::Result<bool> {
    for entry in Dir::read_from(dir)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Ok(false);
        }
    }
    Ok(true)
}

fn valid_export_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn scratch_dir_for(state: &Path, group: &Group, export_name: &str) -> PathBuf {
    state
        .join("scratch")
        .join(format!(
            "{}-{}",
            hex::encode(group.name.as_bytes()),
            group.incarnation
        ))
        .join(export_name)
}

/// Sends `ask` on the host's operator socket and reads its answer: `Err(Ok(status))`
/// when no host listens there.
fn ask_host(state: &Path, ask: &Ask) -> Result<Result<Option<Answer>, i32>, Error> {
    let mut connection = match operator::connect(state) {
        Ok(conn) => conn,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            eprintln!(
                "hirsel store: temporarily unavailable: no host is listening at {}: {error}",
                state.display()
            );
            return Ok(Err(UNAVAILABLE));
        }
        Err(error) => return Err(error.into()),
    };
    connection.send(ask)?;
    Ok(Ok(connection.recv()?))
}

/// The refusal a host answers instead of a backup or a snapshot.
fn host_refused(answer: Option<Answer>, verb: &str) -> Result<i32, Error> {
    match answer {
        Some(Answer::Error(Class::Busy, detail)) => {
            if detail == "Busy" {
                eprintln!("hirsel store: refused: AttemptBusy");
            } else {
                eprintln!("hirsel store: refused: Busy: {detail}");
            }
            Ok(1)
        }
        Some(Answer::Error(_, detail)) => {
            eprintln!("hirsel store: refused: {detail}");
            Ok(1)
        }
        Some(other) => Err(format!("hirsel store {verb}: unexpected reply {other:?}").into()),
        None => {
            eprintln!("hirsel store: temporarily unavailable: host closed the connection");
            Ok(UNAVAILABLE)
        }
    }
}

/// `hirsel store snapshot --state DIR --group NAME -o FILE`: the catalog snapshot the
/// group's serving place takes at its Store's head, written to `to` (STORE-SPEC §1.2).
pub(in crate::request) fn online_snapshot(
    state: &Path,
    group_name: &str,
    to: &Path,
) -> Result<i32, Error> {
    let answer = match ask_host(state, &Ask::Snapshot(group_name.to_owned()))? {
        Ok(answer) => answer,
        Err(status) => return Ok(status),
    };
    match answer {
        Some(Answer::Snapshot(_, bytes)) => {
            // Stage beside `to` at the mode `fs::write` would create, so a crash leaves
            // the old file or the whole snapshot, never a partial one at `to`.
            let beside = to
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let mut staged = tempfile::Builder::new()
                .prefix(".snapshot-")
                .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666))
                .tempfile_in(beside)?;
            io::Write::write_all(&mut staged, &bytes)?;
            hirsel_durable_publish::durable_publish(&staged.into_temp_path(), to)?;
            Ok(0)
        }
        other => host_refused(other, "snapshot"),
    }
}

fn capture_and_seal_offline(source: File, target: File, custody: &Path) -> Result<i32, Error> {
    let scratch = tempfile::tempdir()?;
    let capture_dir = open_dir(scratch.path())?;
    let output = hirsel_cli_launcher::operator_cli::store_process::command(
        "store_tool",
        &source,
        &capture_dir,
    )?
    .arg("backup")
    .output()?;
    drop(source);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            eprint!("{stderr}");
        }
        return Ok(output.status.code().unwrap_or(1));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    let stdout = String::from_utf8(output.stdout)?;
    let mut parts = stdout.split_whitespace();
    let (Some("backup"), Some(store_id), Some("head"), Some(_)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("unexpected store_tool backup output: {stdout:?}").into());
    };
    let status = store_custody::seal_capture(&capture_dir, &target, store_id, custody)?;
    drop((capture_dir, target, scratch));
    Ok(status)
}

fn online_backup(state: &Path, group_name: &str, to: &Path, custody: &Path) -> Result<i32, Error> {
    let target = backup_target(to)?;
    if !dir_is_empty(&target)? {
        return store_custody::repeat_backup(&target, custody);
    }
    let answer = match ask_host(state, &Ask::Backup(group_name.to_owned()))? {
        Ok(answer) => answer,
        Err(status) => return Ok(status),
    };
    match answer {
        Some(Answer::Backup(group, store_hi, store_lo, _head, export_name)) => {
            if !valid_export_name(&export_name) {
                eprintln!("hirsel store: refused: ExportMismatch");
                return Ok(1);
            }
            let src_path = scratch_dir_for(state, &group, &export_name);
            let capture = open_dir(&src_path)?;
            let store_id = format!("{store_hi:016x}{store_lo:016x}");
            let status = store_custody::seal_capture(&capture, &target, &store_id, custody)?;
            drop((capture, target));
            let _ = fs::remove_dir_all(&src_path);
            Ok(status)
        }
        // A cold group's Store is its group directory, opened as the launcher opens it for the
        // group's children (launch.md "Group directories").
        Some(Answer::BackupOffline) => {
            let source = crate::launcher::group_dir::open_existing(state, group_name)?;
            capture_and_seal_offline(source, target, custody)
        }
        other => host_refused(other, "backup"),
    }
}

fn run_custody_init(invocation: Request<Opt>) -> Result<i32, Error> {
    let usage = "usage: hirsel store custody-init (--custody DIR | --state DIR) --deployment ID --tenant ID [--recipient HEX]... [--json]";
    if invocation.positional.is_some() || !invocation.arguments.is_empty() {
        return Err(usage.into());
    }
    let (mut custody, mut state, mut deployment, mut tenant, mut json_out) =
        (None, None, None, None, false);
    let mut recipients = Vec::new();
    for option in invocation.options {
        match option {
            Opt::StoreCustody(v) => custody = Some(PathBuf::from(v)),
            Opt::HostState(v) => state = Some(PathBuf::from(v)),
            Opt::CustodyDeployment(v) => deployment = Some(v),
            Opt::CustodyTenant(v) => tenant = Some(v),
            Opt::CustodyRecipient(v) => recipients.push(v),
            Opt::Json => json_out = true,
            _ => return Err(usage.into()),
        }
    }
    let root = match (custody, state) {
        (Some(c), None) | (None, Some(c)) => c,
        _ => return Err(usage.into()),
    };
    let (Some(deployment), Some(tenant)) = (deployment, tenant) else {
        return Err(usage.into());
    };
    store_custody::custody_init(&root, &deployment, &tenant, &recipients, json_out)
}

fn run_custody_recipient(invocation: Request<Opt>) -> Result<i32, Error> {
    let usage = "usage: hirsel store custody-recipient (--custody DIR | --state DIR) [--epoch N] [--recipient HEX]... [--json]";
    if invocation.positional.is_some() || !invocation.arguments.is_empty() {
        return Err(usage.into());
    }
    let (mut custody, mut state, mut epoch, mut json_out) = (None, None, None, false);
    let mut recipients = Vec::new();
    for option in invocation.options {
        match option {
            Opt::StoreCustody(v) => custody = Some(PathBuf::from(v)),
            Opt::HostState(v) => state = Some(PathBuf::from(v)),
            Opt::CustodyEpoch(v) => {
                let parsed: u64 = v
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("expected --epoch N (positive integer)")?;
                epoch = Some(parsed);
            }
            Opt::CustodyRecipient(v) => recipients.push(v),
            Opt::Json => json_out = true,
            _ => return Err(usage.into()),
        }
    }
    let root = match (custody, state) {
        (Some(c), None) | (None, Some(c)) => c,
        _ => return Err(usage.into()),
    };
    store_custody::custody_recipient(&root, epoch, &recipients, json_out)
}

pub(in crate::request) fn run(invocation: Request<Opt>) -> Result<i32, Error> {
    if invocation.command.name == "store restore" {
        return Ok(hirsel_cli_launcher::operator_cli::pitr::restore(invocation));
    }
    if invocation.command.name == "store custody-init" {
        return run_custody_init(invocation);
    }
    if invocation.command.name == "store custody-recipient" {
        return run_custody_recipient(invocation);
    }
    if invocation.command.name == "store horizon" {
        return hirsel_cli_launcher::operator_cli::store_horizon::run(invocation);
    }
    if matches!(
        invocation.command.name,
        "store inspect" | "store stats" | "store rows" | "store diff" | "store export"
    ) {
        return hirsel_cli_launcher::operator_cli::store_desk::run(invocation);
    }
    let (verb, usage) = match invocation.command.name {
        "store backup" => (
            "backup",
            "store backup DIR TARGET --custody C | store backup --state DIR --group NAME TARGET [--custody C]",
        ),
        "store verify" => ("verify", "store verify DIR [--release EXE]"),
        "store repair" => (
            "repair",
            "store repair DIR --from SRC --custody C [--pointer POINTER]",
        ),
        _ => {
            return Err(
                "usage: hirsel store <inspect|stats|rows|diff|export|horizon|verify|repair|backup|restore|custody-init|custody-recipient>"
                    .into(),
            );
        }
    };
    if verb == "backup" {
        let (mut state, mut group, mut custody) = (None, None, None);
        for option in invocation.options {
            match option {
                Opt::HostState(value) => state = Some(PathBuf::from(value)),
                Opt::GroupName(value) => group = Some(value),
                Opt::StoreCustody(value) => custody = Some(PathBuf::from(value)),
                _ => return Err(format!("usage: hirsel {usage}").into()),
            }
        }
        if state.is_some() || group.is_some() {
            let (Some(state), Some(group), Some(to)) = (state, group, invocation.positional) else {
                return Err(format!("usage: hirsel {usage}").into());
            };
            if !invocation.arguments.is_empty() {
                return Err(format!("usage: hirsel {usage}").into());
            }
            let custody_root = custody.as_deref().unwrap_or(state.as_path());
            return online_backup(&state, &group, Path::new(&to), custody_root);
        }
        let (Some(custody), Some(from), [to]) = (
            custody,
            invocation.positional.as_deref(),
            &invocation.arguments[..],
        ) else {
            return Err(format!("usage: hirsel {usage}").into());
        };
        let target = backup_target(Path::new(to))?;
        if !dir_is_empty(&target)? {
            return store_custody::repeat_backup(&target, &custody);
        }
        let source = open_dir(from)?;
        return capture_and_seal_offline(source, target, &custody);
    }
    if verb == "repair" {
        let (mut image, mut custody, mut pointer) = (None, None, None);
        for option in invocation.options {
            match option {
                Opt::RepairFrom(v) => image = Some(PathBuf::from(v)),
                Opt::StoreCustody(v) => custody = Some(PathBuf::from(v)),
                Opt::StorePointer(v) => pointer = Some(v),
                _ => return Err(format!("usage: hirsel {usage}").into()),
            }
        }
        let (Some(image), Some(custody), Some(store), true) = (
            image,
            custody,
            invocation.positional.as_deref(),
            invocation.arguments.is_empty(),
        ) else {
            return Err(format!("usage: hirsel {usage}").into());
        };
        // In place, like `--release`: the open takes the store's LOCK and the
        // helper exits 75 when a writer holds it. The sealed backup is only read.
        let target = open_dir(store)?;
        wsl_storage::reject_opened(Path::new(store), "Store repair target", &target)?;
        let source = open_dir(&image)?;
        return match store_custody::run_store_open(
            &source,
            &target,
            &custody,
            pointer.as_deref(),
            "repair",
            &[],
        ) {
            Ok(stdout) => {
                print!("{}", String::from_utf8_lossy(&stdout));
                Ok(0)
            }
            Err(failure) => {
                if !failure.stderr.is_empty() {
                    eprint!("{}", failure.stderr);
                }
                Ok(failure.exit_code)
            }
        };
    }
    if !invocation.options.is_empty() {
        return Err(format!("usage: hirsel {usage}").into());
    }
    let Some(from) = invocation.positional.as_deref() else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    if !invocation.arguments.is_empty() {
        return Err(format!("usage: hirsel {usage}").into());
    }
    let image = tempfile::tempdir()?;
    if !copy_store(Path::new(from), image.path())? {
        eprintln!("hirsel store: the store is held by a writer");
        return Ok(hirsel_cli_args::Exit::Blocked.code());
    }
    let source = open_dir(image.path())?;
    let same = source.try_clone()?;
    store_tool(verb, source, same)
}

fn store_tool(verb: &str, source: File, target: File) -> Result<i32, Error> {
    let status =
        hirsel_cli_launcher::operator_cli::store_process::command("store_tool", &source, &target)?
            .arg(verb)
            .status()?;
    drop((source, target));
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
#[path = "host/wsl_store_tests.rs"]
mod wsl_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_cli_args::{Action, parse};

    #[test]
    fn store_backup_parses_online_and_offline_forms() {
        let Action::Invoke(hirsel_cli_args::Invocation::Store(online)) = parse([
            "store".into(),
            "backup".into(),
            "--state".into(),
            "/var/state".into(),
            "--group".into(),
            "app".into(),
            "/tmp/out".into(),
        ])
        .unwrap() else {
            panic!("expected Invoke");
        };
        assert_eq!(online.command.name, "store backup");
        assert_eq!(online.positional.as_deref(), Some("/tmp/out"));
        assert!(online.arguments.is_empty());
        assert_eq!(online.options.len(), 2);

        let Action::Invoke(hirsel_cli_args::Invocation::Store(offline)) = parse([
            "store".into(),
            "backup".into(),
            "/var/store".into(),
            "/tmp/out".into(),
            "--custody".into(),
            "/var/custody".into(),
        ])
        .unwrap() else {
            panic!("expected Invoke");
        };
        assert_eq!(offline.positional.as_deref(), Some("/var/store"));
        assert_eq!(offline.arguments, vec!["/tmp/out"]);
        assert_eq!(offline.options.len(), 1);
    }
}
