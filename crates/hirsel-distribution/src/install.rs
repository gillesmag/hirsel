mod managers;

use crate::{Code, Digest, Failure, Result, Tag};
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, accessat, open};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(crate) const RECEIPT: &str = "install-receipt.json";
pub(crate) const STATE: &str = ".install";
const RECORD_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
    Standalone,
    Homebrew,
    Pacman,
    Nix,
    DevCheckout,
    Unknown,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::Homebrew => "homebrew",
            Self::Pacman => "pacman",
            Self::Nix => "nix",
            Self::DevCheckout => "dev-checkout",
            Self::Unknown => "unknown",
        }
    }
}

pub struct Identity<'a> {
    pub executable: &'a Path,
    pub executable_metadata: &'a Metadata,
    pub registered_root: Option<&'a Path>,
    pub version: &'a str,
    pub target: &'a str,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub v: u8,
    pub install_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub v: u8,
    pub product: String,
    pub install_id: String,
    pub method: String,
    pub installed_by: String,
    pub version: String,
    pub target: String,
    pub archive_sha256: Digest,
    pub prefix: PathBuf,
    pub path: ReceiptPath,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReceiptPath {
    pub policy: PathPolicy,
    pub status: PathStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PathPolicy {
    Manage,
    NoModify,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PathStatus {
    Skipped,
    Preexisting,
    Managed,
    Pending,
}

pub struct Install {
    pub method: Method,
    pub prefix: Option<PathBuf>,
    pub commit: Option<String>,
    pub receipt: Option<(PathBuf, Receipt)>,
    /// Why the compiler itself does not upgrade this installation, and who does.
    pub refusal: Failure,
}

impl Install {
    /// Classify the physical executable and its installation. Explicit
    /// upgrade may query the package database. Local version inspection does not
    /// start a package manager.
    pub fn observe(identity: &Identity<'_>, query_managers: bool) -> Self {
        let build = identity.registered_root.and_then(build_record);
        let commit = build.as_ref().map(|record| record.commit.clone());
        if let Some(manager) = managers::classify(identity.executable, query_managers) {
            return Self {
                commit: commit.or(manager.commit),
                ..manager
            };
        }
        let ownership = if identity.registered_root.is_some()
            && identity.registered_root == identity.executable.parent()
        {
            standalone(
                identity.executable,
                identity.executable_metadata,
                identity.version,
                identity.target,
                build.is_some(),
            )
        } else {
            Err("executable, registration and generation disagree".into())
        };
        match ownership {
            Ok(mut install) => {
                install.commit = commit;
                install
            }
            Err(reason) => Self {
                method: Method::Unknown,
                prefix: None,
                commit,
                receipt: None,
                refusal: unknown(identity.executable, reason),
            },
        }
    }

    pub(crate) fn manager_refusal(executable: &Path) -> Option<Failure> {
        managers::classify(executable, true).map(|install| install.refusal)
    }
}

/// Whether `prefix` holds the `current`-link layout of the installers from
/// before the launcher: `bin/hirsel -> ../current/hirsel` or a `current` link.
pub(crate) fn has_pre_launcher_layout(prefix: &Path) -> Result<bool> {
    let dir = match rustix::fs::open(prefix, crate::fsx::DIR, Mode::empty()) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(false),
        Err(error) => {
            return Err(Failure::filesystem("inspect install prefix", error.into()));
        }
    };
    let public = rustix::fs::readlinkat(&dir, "bin/hirsel", Vec::new());
    Ok(
        public.is_ok_and(|target| target.as_bytes() == PRE_LAUNCHER_PUBLIC.as_bytes())
            || crate::fsx::exists(&dir, "current")?,
    )
}

const PRE_LAUNCHER_PUBLIC: &str = "../current/hirsel";

/// Refuse a prefix written by an installer from before the launcher and name
/// the command that installs a fresh launcher prefix beside it.
pub(crate) fn pre_launcher(prefix: &Path) -> Failure {
    crate::transaction::unusable(
        prefix,
        "holds a Hirsel installation from before the launcher, which cannot be upgraded in place; \
         install again into a new prefix",
    )
}

/// Check the first executable Hirsel on the invoking PATH without running it.
pub(crate) fn check_fresh_path(prefix: &Path, target: &str) -> Result<()> {
    let selected = env::var_os("PATH").and_then(|path| {
        env::split_paths(&path).find_map(|directory| {
            let candidate = directory.join("hirsel");
            accessat(CWD, &candidate, Access::EXEC_OK, AtFlags::EACCESS).ok()?;
            let executable = candidate.canonicalize().ok()?;
            let metadata = executable.metadata().ok()?;
            metadata.is_file().then_some((executable, metadata))
        })
    });
    let Some((executable, metadata)) = selected else {
        return Ok(());
    };
    if executable.starts_with(prefix) {
        return Ok(());
    }
    if let Some(manager) = managers::classify(&executable, false) {
        return Err(manager.refusal);
    }
    let directory = executable
        .parent()
        .expect("resolved executable has a parent");
    let label = directory
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    match standalone(
        &executable,
        &metadata,
        label,
        target,
        build_record(directory).is_some(),
    ) {
        Ok(install) if install.method == Method::Standalone => Ok(()),
        Ok(install) => Err(install.refusal),
        Err(reason) => Err(unknown(&executable, reason)),
    }
}

#[derive(Deserialize)]
pub(crate) struct BuildRecord {
    pub(crate) commit: String,
    pub(crate) hirsel_sha256: Digest,
}

fn build_record(root: &Path) -> Option<BuildRecord> {
    let record: BuildRecord = read_record(&root.join("hirsel-build.json"), false).ok()?;
    let _ = record.hirsel_sha256;
    valid_hex(&record.commit, 40).then_some(record)
}

fn standalone(
    executable: &Path,
    executable_metadata: &Metadata,
    version: &str,
    target: &str,
    recognized_build: bool,
) -> std::result::Result<Install, String> {
    let directory = executable
        .parent()
        .ok_or("executable has no toolchain directory")?;
    if let Some(receipt) =
        crate::launcher::observed(executable, version, target).map_err(|e| e.detail)?
    {
        if !recognized_build || !same_inode(&owned(executable, false)?, executable_metadata) {
            return Err("running compiler differs from its managed generation".into());
        }
        let public = receipt.prefix.join("bin/hirsel");
        return Ok(Install {
            method: Method::Standalone,
            prefix: Some(receipt.prefix.clone()),
            commit: None,
            receipt: Some((directory.join(RECEIPT), receipt)),
            refusal: Failure {
                next: vec![format!("{} upgrade", shell_quote(&display_path(&public)))],
                ..Failure::new(
                    Code::StaleInstall,
                    "upgrade the user default through the public launcher",
                )
            },
        });
    }
    // A compiler that the pre-launcher installer, or that layout's own
    // `hirsel upgrade`, put at `<prefix>/versions/<version>/hirsel`.
    let prefix = directory
        .parent()
        .filter(|path| path.file_name() == Some(OsStr::new("versions")))
        .and_then(Path::parent)
        .ok_or("executable is outside a launcher generation")?;
    if !has_pre_launcher_layout(prefix).map_err(|e| e.detail)? {
        return Err("executable is outside a launcher generation".into());
    }
    Ok(Install {
        method: Method::Unknown,
        prefix: Some(prefix.to_owned()),
        commit: None,
        receipt: None,
        refusal: pre_launcher(prefix),
    })
}

pub(crate) fn validate_receipt(
    receipt: &Receipt,
    id: &str,
    prefix: &Path,
    version: &str,
    target: &str,
) -> std::result::Result<(), String> {
    if receipt.v != 1
        || receipt.product != "hirsel"
        || receipt.install_id != id
        || receipt.method != "standalone"
        || receipt.version != version
        || receipt.target != target
        || receipt.prefix.as_os_str() != prefix.as_os_str()
        || !matches!(
            receipt.installed_by.as_str(),
            "install.sh" | "hirsel upgrade" | "hirsel toolchain"
        )
    {
        return Err(
            "installer receipt does not bind this installation, generation and host".into(),
        );
    }
    Ok(())
}

pub(crate) fn valid_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    a.ino() == b.ino() && a.dev() == b.dev()
}

fn owned(path: &Path, directory: bool) -> std::result::Result<Metadata, String> {
    let valid = path.symlink_metadata().ok().filter(|metadata| {
        (if directory {
            metadata.is_dir()
        } else {
            metadata.is_file()
        }) && metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.mode() & 0o022 == 0
    });
    valid.ok_or_else(|| {
        format!(
            "invalid owner, type or permissions at {}",
            display_path(path)
        )
    })
}

pub(crate) fn read_record<T: DeserializeOwned>(path: &Path, require_owner: bool) -> io::Result<T> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.len() > RECORD_LIMIT
        || require_owner
            && (meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RECORD_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub(crate) fn forbidden_prefix(prefix: &Path) -> bool {
    !prefix.is_absolute()
        || prefix.parent().is_none()
        || std::env::var_os("HOME")
            .and_then(|home| fs::canonicalize(home).ok())
            .as_deref()
            == Some(prefix)
        || [
            "/usr",
            "/System",
            "/nix",
            "/opt/homebrew",
            "/bin",
            "/lib",
            "/etc",
        ]
        .iter()
        .any(|root| prefix.starts_with(root))
        || prefix
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(|byte| byte.is_ascii_control() || *byte == b':')
}

fn refused(
    method: Method,
    prefix: Option<PathBuf>,
    failure: Failure,
    next: Vec<String>,
) -> Install {
    Install {
        method,
        prefix,
        commit: None,
        receipt: None,
        refusal: Failure { next, ..failure },
    }
}

pub(crate) fn unknown(path: &Path, detail: String) -> Failure {
    let path = display_path(path);
    Failure {
        next: vec!["hirsel version --json".into(),
            "curl -fsSL https://hirsel.ai/install.sh | env HIRSEL_INSTALL_DIR=\"$HOME/.hirsel-standalone\" sh".into()],
        ..Failure::new(Code::UnownedPrefix, format!("{path}: {detail}"))
    }
}

pub(crate) fn install_command(prefix: &Path) -> String {
    format!(
        "curl -fsSL https://hirsel.ai/install.sh | env HIRSEL_INSTALL_DIR={} sh",
        shell_quote(&display_path(prefix))
    )
}

pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub fn display_path(path: &Path) -> String {
    match path.to_str() {
        Some(text) if !text.chars().any(char::is_control) => text.into(),
        _ => path
            .as_os_str()
            .as_encoded_bytes()
            .escape_ascii()
            .to_string(),
    }
}
