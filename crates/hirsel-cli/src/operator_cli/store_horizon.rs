//! `hirsel store horizon SOURCE [--state DIR]` (STORE-SPEC §15.6, G-72 (1)).
//! Read-only erasure-horizon inspection: lists every holder that retains bytes
//! and the earliest instant at which all of them have let go.
use super::{
    bucket::{Coordinates, Destination, credentials},
    store_process,
};
use hirsel_cli_args::{Request, StoreOption as O};
use hirsel_core_net::secret_rights::BUCKET_WRITER;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Error = Box<dyn std::error::Error>;

const USAGE: &str = "usage: hirsel store horizon SOURCE [--state DIR]";

fn open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
}

fn read_bucket_coordinates(path: &Path) -> Result<Coordinates, Error> {
    if let Ok(dest) = Destination::read(path) {
        return Ok(dest.location);
    }
    super::context::trusted_path(path, crate::operator::operator_uid())
        .map_err(|f| io::Error::other(f.to_string()))?;
    let raw = fs::read_to_string(path)?;
    let coords: Coordinates = serde_json::from_str(&raw)?;
    coords
        .validate()
        .map_err(|f| io::Error::other(f.to_string()))?;
    Ok(coords)
}

/// Gives `cmd` the first operator Bucket key pair the environment holds as its writer right.
fn configure_bucket_credentials(cmd: &mut Command) -> Result<store_process::SecretPipe, Error> {
    for role in ["HIRSEL_BUCKET", "HIRSEL_RESTORE_BUCKET", "HIRSEL_CHILD"] {
        if let Ok(writer) = credentials(role, BUCKET_WRITER) {
            return Ok(store_process::attach_rights(
                cmd,
                store_process::BUCKET_TOOL_RIGHTS,
                vec![writer],
            )?);
        }
    }
    Err("missing bucket credentials (set HIRSEL_BUCKET_ACCESS_KEY_ID and HIRSEL_BUCKET_SECRET_ACCESS_KEY)".into())
}

/// Collect recording pins from `STATE/catalog` (read-only via `store_desk horizon-pins`)
/// and any raw `.tape` files under `STATE/tapes`. Never writes or takes LOCK.
fn collect_state_lines(state: &Path, group_filter: Option<&str>) -> Result<Vec<u8>, Error> {
    let mut lines = Vec::new();
    let catalog = state.join("catalog");
    if catalog.is_dir() {
        let dir = open_dir(&catalog)?;
        let mut cmd = store_process::desk_command(&dir)?;
        cmd.arg("horizon-pins");
        if let Some(filter) = group_filter {
            cmd.arg(filter);
        }
        let output = cmd.output()?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            return Err(
                format!("hirsel store horizon: failed to read state catalog: {detail}").into(),
            );
        }
        lines.extend_from_slice(&output.stdout);
    } else {
        lines.extend_from_slice(b"state\n");
    }
    let tapes_dir = state.join("tapes");
    if tapes_dir.is_dir() {
        let mut names: Vec<String> = Vec::new();
        for entry in fs::read_dir(&tapes_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if text.ends_with(".tape") {
                names.push(text.into_owned());
            }
        }
        names.sort();
        for name in names {
            writeln!(lines, "tape unbounded tape:{name}")?;
        }
    }
    Ok(lines)
}

fn run_with_stdin(
    mut cmd: Command,
    rights: Option<store_process::SecretPipe>,
    stdin_bytes: &[u8],
) -> Result<i32, Error> {
    cmd.stdin(Stdio::piped());
    let mut child = store_process::spawn_with_rights(cmd, rights)?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(stdin_bytes)?;
    }
    let status = child.wait()?;
    Ok(status.code().unwrap_or(1))
}

pub(crate) fn run(invocation: Request<O>) -> Result<i32, Error> {
    if !invocation.arguments.is_empty() {
        return Err(USAGE.into());
    }
    let mut state: Option<PathBuf> = None;
    for option in invocation.options {
        match option {
            O::HostState(dir) => state = Some(PathBuf::from(dir)),
            _ => return Err(USAGE.into()),
        }
    }
    let Some(source) = invocation.positional.as_deref() else {
        return Err(USAGE.into());
    };
    if let Some(profile) = source.strip_prefix('@') {
        let coords = read_bucket_coordinates(Path::new(profile))?;
        let extra = match state.as_deref() {
            Some(dir) => collect_state_lines(dir, None)?,
            None => Vec::new(),
        };
        let tmp = tempfile::tempdir()?;
        let slot = open_dir(tmp.path())?;
        let mut cmd = store_process::command("bucket_tool", &slot, &slot)?;
        coords.configure(&mut cmd, "BUCKET_TOOL_CHILD");
        let rights = configure_bucket_credentials(&mut cmd)?;
        cmd.env("BUCKET_TOOL_CHILD_LEVEL", "bucket")
            .env("BUCKET_TOOL_SOURCE_PLACE_ENDPOINT", "")
            .env("BUCKET_TOOL_HOST_STREAM_ENDPOINT", "")
            .arg("horizon-bucket");
        return run_with_stdin(cmd, Some(rights), &extra);
    }
    if let Some(group_spec) = source.strip_prefix("group:") {
        let Some(state_dir) = state.as_deref() else {
            return Err("hirsel store horizon group:NAME requires --state DIR".into());
        };
        let (name, filter) = match group_spec.split_once('@') {
            Some((n, inc)) if !n.is_empty() && inc.parse::<u64>().is_ok() => (n, inc.to_owned()),
            None if !group_spec.is_empty() => (group_spec, format!("group:{group_spec}")),
            _ => return Err("expected group:NAME[@INCARNATION]".into()),
        };
        let dir = crate::launcher::group_dir::open_existing(state_dir, name)?;
        let extra = collect_state_lines(state_dir, Some(&filter))?;
        let mut cmd = store_process::desk_command(&dir)?;
        cmd.arg("horizon");
        return run_with_stdin(cmd, None, &extra);
    }
    let dir = open_dir(Path::new(source))?;
    let extra = match state.as_deref() {
        Some(dir) => collect_state_lines(dir, None)?,
        None => Vec::new(),
    };
    let mut cmd = store_process::desk_command(&dir)?;
    cmd.arg("horizon");
    run_with_stdin(cmd, None, &extra)
}
