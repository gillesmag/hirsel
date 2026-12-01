//! `hirsel store backup DIR TARGET`, `hirsel store backup --state DIR --group NAME TARGET`
//! and `hirsel store verify DIR` (§15.6): open the directories and run the installed
//! `libexec/hirsel/store_tool` with them as fds 8 and 9. `hirsel store inspect`, `stats` and
//! `rows` (§15.8) open SOURCE read-only and run `libexec/hirsel/store_desk` on it. Online backup
//! routes through the running host's `STATE/operator.sock` so the serving place runs
//! `begin_backup`/`export_copy`/`release_export` without stopping, then materializes the
//! image into `TARGET` with `EXPORT` last.

use super::dry_run::copy_store;
use crate::launcher::session::Group;
use crate::operator::{self, Answer, Ask, Class};
use hirsel_cli_args::{Request, StoreOption as Opt};
use hirsel_core_ids::hex;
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

fn ensure_empty_target(to: &Path) -> Result<bool, Error> {
    match fs::create_dir(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(fs::read_dir(to)?.next().is_none())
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

fn move_or_copy_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => {}
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            fs::copy(from, to)?;
            let file = OpenOptions::new().read(true).open(to)?;
            file.sync_all()?;
            fs::remove_file(from)?;
        }
        Err(err) => return Err(err),
    }
    Ok(())
}

/// Moves every file from the host's scratch backup directory `from` into the empty `to`
/// directory, moving `EXPORT` last and fsyncing `to` so an interrupted copy never looks
/// like a finished backup (STORE-SPEC §15.3/§15.4). Removes `from` when finished.
fn materialize_backup(from: &Path, to: &Path) -> io::Result<()> {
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
        move_or_copy_file(&from.join(&name), &to.join(&name))?;
    }
    open_dir(to)?.sync_all()?;
    move_or_copy_file(&from.join("EXPORT"), &to.join("EXPORT"))?;
    open_dir(to)?.sync_all()?;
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
            fs::write(to, bytes)?;
            Ok(0)
        }
        other => host_refused(other, "snapshot"),
    }
}

fn online_backup(state: &Path, group_name: &str, to: &Path) -> Result<i32, Error> {
    if !ensure_empty_target(to)? {
        eprintln!("hirsel store: refused: Exists");
        return Ok(1);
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
            materialize_backup(&src, to)?;
            println!("backup {store_hi:016x}{store_lo:016x} head {head}");
            Ok(0)
        }
        Some(Answer::BackupOffline(store_path)) => {
            let source = open_dir(store_path)?;
            let target = open_dir(to)?;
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
        "store inspect" | "store stats" | "store rows"
    ) {
        return desk(invocation);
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
                "usage: hirsel store <inspect|stats|rows|verify|repair|backup|restore>".into(),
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
        return store_tool("repair", open_dir(store)?, open_dir(image)?);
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
            return Ok(75);
        }
        let source = open_dir(image.path())?;
        let same = source.try_clone()?;
        return store_tool(verb, source, same);
    }
    let [to] = &invocation.arguments[..] else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    let source = open_dir(from)?;
    match fs::create_dir(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let target = open_dir(to)?;
    store_tool(verb, source, target)
}

/// `store inspect`, `stats` and `rows`. Over a Directory SOURCE the desk helper reads it
/// through a read-only descriptor at `latest`. Over `group:NAME[@INCARNATION]` the helper
/// reads the group's serving Place through its host (`operator_cli::store_served`). Another
/// selector than `latest` needs an archive.
fn desk(invocation: Request<Opt>) -> Result<i32, Error> {
    let verb = invocation.command.name.trim_start_matches("store ");
    let usage = match verb {
        "rows" => {
            "store rows SOURCE COLLECTION [--state DIR | --context NAME] [--at SELECTOR] [--key KEY] [--lo KEY] [--hi KEY] [--limit N] [--json]"
        }
        "inspect" => {
            "store inspect SOURCE [--state DIR | --context NAME] [--at SELECTOR] [--schema]"
        }
        _ => "store stats SOURCE [--state DIR | --context NAME] [--at SELECTOR]",
    };
    let Some(from) = invocation.positional.as_deref() else {
        return Err(format!("usage: hirsel {usage}").into());
    };
    let group = from.strip_prefix("group:");
    let mut argv: Vec<String> = vec![match group {
        Some(_) => format!("served-{verb}"),
        None => verb.to_owned(),
    }];
    if verb == "rows" {
        let [collection] = &invocation.arguments[..] else {
            return Err(format!("usage: hirsel {usage}").into());
        };
        argv.push(collection.clone());
    } else if !invocation.arguments.is_empty() {
        return Err(format!("usage: hirsel {usage}").into());
    }
    let (mut state, mut context) = (None, None);
    for option in invocation.options {
        let (flag, value) = match option {
            Opt::DeskAt(selector) if selector == "latest" => continue,
            Opt::DeskAt(selector) => {
                let source = if group.is_some() {
                    "served"
                } else {
                    "Directory"
                };
                eprintln!(
                    "hirsel store: refused: NoArchive: --at {selector} needs an archive, and a {source} source has only latest"
                );
                return Ok(1);
            }
            Opt::HostState(dir) if group.is_some() => {
                state = Some(PathBuf::from(dir));
                continue;
            }
            Opt::Context(name) if group.is_some() => {
                context = Some(name);
                continue;
            }
            Opt::DeskKey(key) => ("--key", Some(key)),
            Opt::DeskLo(key) => ("--lo", Some(key)),
            Opt::DeskHi(key) => ("--hi", Some(key)),
            Opt::DeskLimit(n) => ("--limit", Some(n)),
            Opt::DeskSchema => ("--schema", None),
            Opt::Json => ("--json", None),
            _ => return Err(format!("usage: hirsel {usage}").into()),
        };
        argv.push(flag.to_owned());
        argv.extend(value);
    }
    if let Some(written) = group {
        return crate::operator_cli::store_served::run(
            written,
            state.as_deref(),
            context.as_deref(),
            &argv,
        );
    }
    let source = open_dir(from)?;
    let status = crate::operator_cli::store_process::desk_command(&source)?
        .args(&argv)
        .status()?;
    drop(source);
    Ok(status.code().unwrap_or(1))
}

fn store_tool(verb: &str, source: File, target: File) -> Result<i32, Error> {
    let status = crate::operator_cli::store_process::command("store_tool", &source, &target)?
        .arg(verb)
        .status()?;
    drop((source, target));
    Ok(status.code().unwrap_or(1))
}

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
        fs::write(src.join("MANIFEST"), b"manifest-bytes").unwrap();
        fs::write(src.join("j-1"), b"journal-bytes").unwrap();
        assert!(materialize_backup(&src, &dst).is_err());

        fs::write(src.join("EXPORT"), b"export-bytes").unwrap();
        materialize_backup(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(dst.join("MANIFEST")).unwrap(), b"manifest-bytes");
        assert_eq!(fs::read(dst.join("j-1")).unwrap(), b"journal-bytes");
        assert_eq!(fs::read(dst.join("EXPORT")).unwrap(), b"export-bytes");
    }
}
