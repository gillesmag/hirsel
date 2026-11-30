//! Shell integration: the prefix `env` scripts and the journaled startup-file
//! edits a fresh managed install makes. Upgrades never edit startup files.
use crate::{
    Digest, Failure, Result,
    fsx::{self, fs},
    install::{PathPolicy, display_path, shell_quote},
};
use rustix::{
    fd::OwnedFd,
    fs::{FlockOperation, Mode, OFlags, flock, open},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

const LEDGER: &str = "path.json";
const RC_LIMIT: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    Pending,
    Applied,
    Abandoned,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file: PathBuf,
    added: String,
    prior_present: bool,
    before_sha256: Option<Digest>,
    after_sha256: Digest,
    state: State,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    v: u8,
    policy: PathPolicy,
    edits: Vec<Edit>,
    ci_hint: Option<PathBuf>,
}

fn posix_env(bin: &str) -> String {
    let quoted = shell_quote(bin);
    format!(
        "# Hirsel shell integration; managed by the Hirsel installer.\n\
         case \":${{PATH}}:\" in\n  *:{quoted}:*) ;;\n  *) export PATH={quoted}\":${{PATH}}\" ;;\nesac\n"
    )
}

fn fish_env(bin: &str) -> String {
    let quoted = shell_quote(bin);
    format!(
        "# Hirsel shell integration; managed by the Hirsel installer.\n\
         if not contains -- {quoted} $PATH\n    set -gx PATH {quoted} $PATH\nend\n"
    )
}

/// Record the v0 startup integration as preexisting without editing it.
pub(crate) fn preserve_existing(state: &OwnedFd) -> Result<()> {
    let ledger = Ledger {
        v: 1,
        policy: PathPolicy::Preserve,
        edits: Vec::new(),
        ci_hint: None,
    };
    fsx::write_record(state, LEDGER, &ledger)
}

/// Write the stable env scripts and, for a fresh managed install, attach
/// startup edits recorded in the PATH ledger. Returns notes for the user.
pub(crate) fn reconcile(
    dir: &OwnedFd,
    state: &OwnedFd,
    prefix: &Path,
    policy: Option<PathPolicy>,
) -> Result<Vec<String>> {
    let existing = fsx::read_record::<Ledger>(state, LEDGER)?;
    if existing
        .as_ref()
        .is_some_and(|ledger| ledger.policy == PathPolicy::Preserve)
    {
        return Ok(Vec::new());
    }
    let bin = display_path(&prefix.join("bin"));
    for (name, body) in [("env", posix_env(&bin)), ("env.fish", fish_env(&bin))] {
        if fsx::read_bytes(dir, name)?.as_deref() != Some(body.as_bytes()) {
            fsx::write_bytes(dir, name, body.as_bytes(), 0o644)?;
        }
    }
    let mut ledger = match existing {
        Some(ledger) => ledger,
        None => {
            let Some(policy) = policy else {
                return Ok(Vec::new());
            };
            let mut ledger = Ledger {
                v: 1,
                policy,
                edits: Vec::new(),
                ci_hint: None,
            };
            if policy == PathPolicy::Manage {
                plan_edits(&mut ledger, prefix, &bin)?;
            }
            fsx::write_record(state, LEDGER, &ledger)?;
            ledger
        }
    };
    let mut notes = Vec::new();
    if ledger.edits.iter().any(|edit| edit.state == State::Pending) {
        let _guard = rc_lock()?;
        for edit in ledger
            .edits
            .iter_mut()
            .filter(|edit| edit.state == State::Pending)
        {
            edit.state = apply(edit);
            if edit.state == State::Abandoned {
                notes.push(format!(
                    "{} changed while Hirsel was installing; add `{}` to it yourself",
                    display_path(&edit.file),
                    edit.added.trim_end()
                ));
            }
        }
        fsx::write_record(state, LEDGER, &ledger)?;
    }
    if ledger.policy == PathPolicy::Manage && ledger.edits.is_empty() && ledger.ci_hint.is_none() {
        notes.push(format!(
            "add {bin} to PATH: . {}",
            shell_quote(&display_path(&prefix.join("env")))
        ));
    }
    Ok(notes)
}

fn plan_edits(ledger: &mut Ledger, prefix: &Path, bin: &str) -> Result<()> {
    if let Some(ci) = env::var_os("GITHUB_PATH").filter(|value| !value.is_empty()) {
        let ci = PathBuf::from(ci);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&ci)
            .map_err(fsx::io_failure("append CI PATH hint"))?;
        file.write_all(format!("{bin}\n").as_bytes())
            .map_err(fsx::io_failure("append CI PATH hint"))?;
        ledger.ci_hint = Some(ci);
        return Ok(());
    }
    let on_path = env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|entry| entry == Path::new(bin)));
    if on_path {
        return Ok(());
    }
    let Some(home) = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
    else {
        return Ok(());
    };
    let shell = env::var_os("SHELL").map(PathBuf::from).unwrap_or_default();
    let shell = shell
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let env_file = shell_quote(&display_path(&prefix.join("env")));
    let (file, line) = match shell {
        "fish" => {
            let config = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            let fish = shell_quote(&display_path(&prefix.join("env.fish")));
            (
                config.join("fish/conf.d/hirsel.fish"),
                format!("source {fish}\n"),
            )
        }
        "zsh" => {
            let base = env::var_os("ZDOTDIR")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.clone());
            (base.join(".zshrc"), format!(". {env_file}\n"))
        }
        "bash" => (
            home.join(crate::host::BASH_STARTUP),
            format!(". {env_file}\n"),
        ),
        _ => (home.join(".profile"), format!(". {env_file}\n")),
    };
    let file = resolve_rc(&file);
    let before = read_rc(&file)?;
    if before
        .as_deref()
        .is_some_and(|text| text.windows(line.len()).any(|w| w == line.as_bytes()))
    {
        return Ok(());
    }
    let added = if before
        .as_deref()
        .is_some_and(|text| !text.is_empty() && !text.ends_with(b"\n"))
    {
        format!("\n{line}")
    } else {
        line
    };
    let mut after = before.clone().unwrap_or_default();
    after.extend_from_slice(added.as_bytes());
    ledger.edits.push(Edit {
        file,
        added,
        prior_present: before.is_some(),
        before_sha256: before.as_deref().map(Digest::of),
        after_sha256: Digest::of(&after),
        state: State::Pending,
    });
    Ok(())
}

/// A user-owned rc symlink is edited through its resolved regular file.
fn resolve_rc(file: &Path) -> PathBuf {
    match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            file.canonicalize().unwrap_or_else(|_| file.into())
        }
        _ => file.into(),
    }
}

fn read_rc(file: &Path) -> Result<Option<Vec<u8>>> {
    match File::open(file) {
        Ok(handle) => {
            let mut bytes = Vec::new();
            handle
                .take(RC_LIMIT)
                .read_to_end(&mut bytes)
                .map_err(fsx::io_failure("read shell startup file"))?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Failure::filesystem("read shell startup file", error)),
    }
}

/// Apply one pending edit if the file still has the exact planned content.
fn apply(edit: &Edit) -> State {
    let Ok(current) = read_rc(&edit.file) else {
        return State::Abandoned;
    };
    if current.as_deref().map(Digest::of) == Some(edit.after_sha256) {
        return State::Applied;
    }
    if current.as_deref().map(Digest::of) != edit.before_sha256 {
        return State::Abandoned;
    }
    let meta = std::fs::metadata(&edit.file).ok();
    if meta
        .as_ref()
        .is_some_and(|meta| meta.nlink() > 1 || !meta.is_file())
    {
        return State::Abandoned;
    }
    let mut bytes = current.unwrap_or_default();
    bytes.extend_from_slice(edit.added.as_bytes());
    let mode = meta.map_or(0o644, |meta| meta.permissions().mode() & 0o7777);
    match replace(&edit.file, &bytes, mode) {
        Ok(()) => State::Applied,
        Err(_) => State::Abandoned,
    }
}

fn replace(file: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let parent = file.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".hirsel-rc-")
        .tempfile_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    temp.as_file().sync_all()?;
    temp.persist(file).map_err(|error| error.error)?;
    File::open(parent)?.sync_all()
}

/// One advisory lock for startup files shared by every prefix of this user.
fn rc_lock() -> Result<OwnedFd> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .ok_or_else(|| Failure::input("HOME", "HOME is not set"))?
        .join("hirsel");
    std::fs::create_dir_all(&base).map_err(fsx::io_failure("create shell integration lock"))?;
    let lock = open(
        base.join("startup-files.lock").as_path(),
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(fs("open shell integration lock"))?;
    flock(&lock, FlockOperation::LockExclusive).map_err(fs("lock shell integration"))?;
    Ok(lock)
}

/// Remove only the recognizable v0 scripts. Startup entries remain preexisting.
fn remove_legacy_env(dir: &OwnedFd, prefix: &Path) -> Result<()> {
    let bin = display_path(&prefix.join("bin"));
    let quoted = shell_quote(&bin);
    let posix = format!(
        "case \":${{PATH:-}}:\" in\n    *:{quoted}:*) ;;\n    *) export PATH={quoted}${{PATH:+\":$PATH\"}} ;;\nesac\n"
    );
    let fish = format!(
        "fish_add_path --path '{}'\n",
        bin.replace('\\', "\\\\").replace('\'', "\\'")
    );
    for (name, expected) in [("env", posix), ("env.fish", fish)] {
        let Ok(Some(file)) = fsx::open_owned_file(dir, name) else {
            continue;
        };
        let mut found = Vec::new();
        file.take(expected.len() as u64 + 1)
            .read_to_end(&mut found)
            .map_err(fsx::io_failure("read legacy environment script"))?;
        if found == expected.as_bytes() {
            fsx::remove(dir, name)?;
        }
    }
    Ok(())
}

/// Remove verified installer-owned startup edits and the env scripts.
pub(crate) fn remove(
    dir: &OwnedFd,
    state: &OwnedFd,
    prefix: &Path,
    policy: Option<PathPolicy>,
) -> Result<Vec<String>> {
    let ledger = fsx::read_record::<Ledger>(state, LEDGER)?;
    let mut notes = Vec::new();
    if let Some(ledger) = ledger.filter(|_| policy.is_none()) {
        let applied: Vec<&Edit> = ledger
            .edits
            .iter()
            .filter(|edit| edit.state == State::Applied)
            .collect();
        if !applied.is_empty() {
            let _guard = rc_lock()?;
            for edit in applied {
                if !unapply(edit) {
                    notes.push(format!(
                        "left `{}` in {}; remove it yourself",
                        edit.added.trim(),
                        display_path(&edit.file)
                    ));
                }
            }
        }
    }
    if policy == Some(PathPolicy::Preserve) {
        remove_legacy_env(dir, prefix)?;
    } else {
        for name in ["env", "env.fish"] {
            fsx::remove(dir, name)?;
        }
    }
    fsx::remove(state, LEDGER)?;
    Ok(notes)
}

fn unapply(edit: &Edit) -> bool {
    let Ok(Some(current)) = read_rc(&edit.file) else {
        return true;
    };
    let added = edit.added.as_bytes();
    let found: Vec<usize> = current
        .windows(added.len())
        .enumerate()
        .filter_map(|(at, window)| (window == added).then_some(at))
        .collect();
    let [at] = found[..] else { return false };
    let mut bytes = current[..at].to_vec();
    bytes.extend_from_slice(&current[at + added.len()..]);
    if bytes.is_empty() && !edit.prior_present {
        return std::fs::remove_file(&edit.file).is_ok();
    }
    let mode =
        std::fs::metadata(&edit.file).map_or(0o644, |meta| meta.permissions().mode() & 0o7777);
    replace(&edit.file, &bytes, mode).is_ok()
}
