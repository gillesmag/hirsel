//! `hirsel store backup DIR TARGET`, `hirsel store backup --state DIR --group NAME TARGET`
//! and `hirsel store verify DIR` (§15.6): open the directories and run the installed
//! `libexec/hirsel/store_tool` with them as fds 8 and 9. `hirsel store inspect`, `stats` and
//! `rows` (§15.8) open SOURCE read-only and run `libexec/hirsel/store_desk` on it. Online backup
//! routes through the running host's `STATE/operator.sock` so the serving place runs
//! `begin_backup`/`export_copy`/`release_export` without stopping, then materializes the
//! image into `TARGET` with `EXPORT` last.

use super::dry_run::copy_store;
use crate::host::wsl_storage;
use crate::launcher::session::Group;
use crate::operator::{self, Answer, Ask, Class};
use hirsel_cli_args::{Request, StoreOption as Opt};
use hirsel_core_ids::hex;
use rustix::fs::{CWD, Dir, Mode, OFlags, openat, renameat};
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

fn move_or_copy_file(from: &Path, to: &File, name: &std::ffi::OsStr) -> io::Result<()> {
    File::open(from)?.sync_all()?;
    #[expect(
        clippy::disallowed_methods,
        reason = "durable publish by hand: the file is synced first and the caller syncs `to`, EXPORT last"
    )]
    match renameat(CWD, from, to, name) {
        Ok(()) => {}
        Err(rustix::io::Errno::XDEV) => {
            // Copied under a staging name, so `name` appears only with its whole content.
            let mut staged = std::ffi::OsString::from(".");
            staged.push(name);
            staged.push(".partial");
            let mut source = File::open(from)?;
            let permissions = source.metadata()?.permissions();
            let mut target = File::from(openat(
                to,
                &staged,
                OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            io::copy(&mut source, &mut target)?;
            target.set_permissions(permissions)?;
            target.sync_all()?;
            #[expect(
                clippy::disallowed_methods,
                reason = "durable publish by hand between descriptors: the copy is synced above and the caller syncs `to`"
            )]
            renameat(to, &staged, to, name)?;
            fs::remove_file(from)?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

/// Moves every file from the host's scratch backup directory `from` into the empty `to`
/// directory, moving `EXPORT` last and fsyncing `to` so an interrupted copy never looks
/// like a finished backup (STORE-SPEC §15.3/§15.4). Removes `from` when finished.
fn materialize_backup(from: &Path, to: &File) -> io::Result<()> {
    let mut names = Vec::new();
    let mut has_export = false;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "EXPORT" {
            has_export = true;
        } else {
            names.push(name);
        }
    }
    if !has_export {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "backup image is missing EXPORT",
        ));
    }
    for name in names {
        move_or_copy_file(&from.join(&name), to, &name)?;
    }
    to.sync_all()?;
    move_or_copy_file(&from.join("EXPORT"), to, "EXPORT".as_ref())?;
    to.sync_all()?;
    let _ = fs::remove_dir_all(from);
    Ok(())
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
            hirsel_host_tools::durable_publish(&staged.into_temp_path(), to)?;
            Ok(0)
        }
        other => host_refused(other, "snapshot"),
    }
}

fn online_backup(state: &Path, group_name: &str, to: &Path) -> Result<i32, Error> {
    let target = backup_target(to)?;
    for entry in Dir::read_from(&target)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            eprintln!("hirsel store: refused: Exists");
            return Ok(1);
        }
    }
    let answer = match ask_host(state, &Ask::Backup(group_name.to_owned()))? {
        Ok(answer) => answer,
        Err(status) => return Ok(status),
    };
    match answer {
        Some(Answer::Backup(group, store_hi, store_lo, head, export_name)) => {
            if !valid_export_name(&export_name) {
                eprintln!("hirsel store: refused: ExportMismatch");
                return Ok(1);
            }
            let src = scratch_dir_for(state, &group, &export_name);
            materialize_backup(&src, &target)?;
            println!("backup {store_hi:016x}{store_lo:016x} head {head}");
            Ok(0)
        }
        // A cold group's Store is its group directory, opened as the launcher opens it for the
        // group's children (launch.md "Group directories"), whatever path the answer names.
        Some(Answer::BackupOffline(_)) => {
            let source = crate::launcher::group_dir::open_existing(state, group_name)?;
            store_tool("backup", source, target)
        }
        other => host_refused(other, "backup"),
    }
}

pub(in crate::request) fn run(invocation: Request<Opt>) -> Result<i32, Error> {
    if invocation.command.name.starts_with("preview ") {
        return Ok(crate::operator_cli::preview_mount::run(invocation));
    }
    if invocation.command.name.starts_with("store archive ") {
        return Ok(crate::operator_cli::archive::run(invocation));
    }
    if invocation.command.name == "store restore" {
        return Ok(crate::operator_cli::pitr::restore(invocation));
    }
    if matches!(
        invocation.command.name,
        "store inspect" | "store stats" | "store rows" | "store diff" | "store export"
    ) {
        return crate::operator_cli::store_desk::run(invocation);
    }
    let (verb, usage) = match invocation.command.name {
        "store backup" => (
            "backup",
            "store backup DIR TARGET | store backup --state DIR --group NAME TARGET",
        ),
        "store verify" => ("verify", "store verify DIR [--release EXE]"),
        "store repair" => ("repair", "store repair DIR --from SRC"),
        _ => {
            return Err(
                "usage: hirsel store <inspect|stats|rows|diff|export|verify|repair|backup|restore>"
                    .into(),
            );
        }
    };
    if verb == "backup" && !invocation.options.is_empty() {
        let mut state: Option<PathBuf> = None;
        let mut group: Option<String> = None;
        for option in invocation.options {
            match option {
                Opt::HostState(value) => state = Some(PathBuf::from(value)),
                Opt::GroupName(value) => group = Some(value),
                _ => return Err(format!("usage: hirsel {usage}").into()),
            }
        }
        let (Some(state), Some(group), Some(to)) = (state, group, invocation.positional) else {
            return Err(format!("usage: hirsel {usage}").into());
        };
        if !invocation.arguments.is_empty() {
            return Err(format!("usage: hirsel {usage}").into());
        }
        return online_backup(&state, &group, Path::new(&to));
    }
    if verb == "repair" {
        let ([Opt::RepairFrom(image)], Some(store), true) = (
            &invocation.options[..],
            invocation.positional.as_deref(),
            invocation.arguments.is_empty(),
        ) else {
            return Err(format!("usage: hirsel {usage}").into());
        };
        // In place, like `--release`: the open takes the store's LOCK and the
        // helper exits 75 when a writer holds it. The image is only read.
        let target = open_dir(store)?;
        wsl_storage::reject_opened(Path::new(store), "Store repair target", &target)?;
        return store_tool("repair", target, open_dir(image)?);
    }
    if !invocation.options.is_empty() {
        return Err(format!("usage: hirsel {usage}").into());
    }
    let Some(from) = invocation.positional.as_deref() else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    if verb == "verify" {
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
        return store_tool(verb, source, same);
    }
    let [to] = &invocation.arguments[..] else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    let source = open_dir(from)?;
    let target = backup_target(Path::new(to))?;
    store_tool(verb, source, target)
}

fn store_tool(verb: &str, source: File, target: File) -> Result<i32, Error> {
    let status = crate::operator_cli::store_process::command("store_tool", &source, &target)?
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
        ])
        .unwrap() else {
            panic!("expected Invoke");
        };
        assert_eq!(offline.positional.as_deref(), Some("/var/store"));
        assert_eq!(offline.arguments, vec!["/tmp/out"]);
        assert!(offline.options.is_empty());
    }

    #[test]
    fn materialize_backup_moves_files_and_refuses_missing_export() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let target = open_dir(&dst).unwrap();
        fs::write(src.join("MANIFEST"), b"manifest-bytes").unwrap();
        fs::write(src.join("j-1"), b"journal-bytes").unwrap();
        assert!(materialize_backup(&src, &target).is_err());

        fs::write(src.join("EXPORT"), b"export-bytes").unwrap();
        let opened = root.path().join("opened");
        fs::rename(&dst, &opened).unwrap();
        fs::create_dir(&dst).unwrap();
        materialize_backup(&src, &target).unwrap();
        assert!(!src.exists());
        assert!(fs::read_dir(dst).unwrap().next().is_none());
        assert_eq!(
            fs::read(opened.join("MANIFEST")).unwrap(),
            b"manifest-bytes"
        );
        assert_eq!(fs::read(opened.join("j-1")).unwrap(), b"journal-bytes");
        assert_eq!(fs::read(opened.join("EXPORT")).unwrap(), b"export-bytes");
    }
}
