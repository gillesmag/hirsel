mod managers;

use crate::{Code, Digest, Failure, Result, Tag};
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, accessat, open};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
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
    LegacyStandalone,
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
            Self::LegacyStandalone => "legacy-standalone",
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
    Preserve,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PathStatus {
    Skipped,
    Preexisting,
    Managed,
    Pending,
}

pub type TagHistory = BTreeMap<String, Digest>;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub v: u8,
    pub install_id: String,
    pub previous: Option<String>,
    pub tags: TagHistory,
    pub inventory_sha256: TagHistory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrolled: Option<Tag>,
}

impl History {
    pub(crate) fn enrollment_is_bound(&self) -> bool {
        self.enrolled
            .as_ref()
            .is_none_or(|tag| self.tags.contains_key(&tag.canonical()))
    }

    pub(crate) fn inventory_mode(&self, version: &str) -> crate::tree::InventoryMode {
        if self
            .enrolled
            .as_ref()
            .is_some_and(|tag| tag.version().to_string() == version)
        {
            crate::tree::InventoryMode::Legacy
        } else {
            crate::tree::InventoryMode::Managed
        }
    }
}

pub struct Install {
    pub method: Method,
    pub prefix: Option<PathBuf>,
    pub commit: Option<String>,
    pub receipt: Option<(PathBuf, Receipt)>,
    refusal: Option<Failure>,
}

/// Validated source of an explicit CLI upgrade. Revalidate under the writer
/// lock before using these facts to publish anything.
pub struct Active {
    pub prefix: PathBuf,
    pub receipt: Receipt,
    pub tag: Tag,
    pub history: TagHistory,
}

impl Install {
    /// Classify the physical executable and its installation. Explicit
    /// upgrade may query the package database. Local version inspection does not
    /// start a package manager.
    pub fn observe(identity: &Identity<'_>, query_managers: bool) -> Self {
        let build = identity.registered_root.and_then(build_record);
        let commit = build.as_ref().map(|record| record.commit.clone());
        if let Some(manager) = managers::classify(identity.executable, query_managers) {
            return Self { commit, ..manager };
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
                refusal: Some(unknown(identity.executable, reason)),
            },
        }
    }

    pub(crate) fn manager_refusal(executable: &Path) -> Option<Failure> {
        managers::classify(executable, true).and_then(|install| install.refusal)
    }

    pub fn into_active(self) -> Result<Active> {
        if let Some(refusal) = self.refusal {
            return Err(refusal);
        }
        let prefix = self.prefix.expect("managed install has a prefix");
        let (_, receipt) = self.receipt.expect("managed install has a receipt");
        let state = prefix.join(STATE);
        for dir in [
            &prefix,
            &state,
            &prefix.join("versions"),
            &prefix.join("bin"),
        ] {
            let meta = owned(dir, true).map_err(|reason| unknown(&prefix, reason))?;
            if meta.mode() & 0o300 != 0o300 {
                return Err(Failure::new(
                    Code::Filesystem,
                    format!("{} is not writable", display_path(dir)),
                ));
            }
        }
        let history = read_optional_owned::<History>(&state.join("history.json"))
            .map_err(|reason| unknown(&prefix, reason))?
            .map(|history| {
                if history.v != 1
                    || history.install_id != receipt.install_id
                    || history.tags.keys().ne(history.inventory_sha256.keys())
                    || !history.enrollment_is_bound()
                    || history
                        .previous
                        .as_deref()
                        .is_some_and(|tag| tag.parse::<Tag>().is_err())
                    || history
                        .tags
                        .keys()
                        .any(|key| Tag::try_from(key.clone()).is_err())
                {
                    return Err(Failure::integrity("invalid install tag history"));
                }
                Ok(history.tags)
            })
            .transpose()?
            .unwrap_or_default();
        let tag: Tag = receipt.version.parse()?;
        if history
            .get(&tag.canonical())
            .is_some_and(|seen| *seen != receipt.archive_sha256)
        {
            return Err(Failure::integrity(
                "active receipt disagrees with install tag history",
            ));
        }
        Ok(Active {
            prefix,
            receipt,
            tag,
            history,
        })
    }
}

impl Active {
    pub fn check_retained(&self, plan: &crate::Plan) -> Result<()> {
        if self.tag == plan.selected {
            return Ok(());
        }
        let tree = self
            .prefix
            .join("versions")
            .join(plan.selected.version().to_string());
        match tree.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(Failure::filesystem("inspect selected generation", error)),
            Ok(_) => {}
        }
        owned(&tree, true).map_err(|error| unknown(&tree, error))?;
        let receipt =
            read_owned::<Receipt>(&tree.join(RECEIPT)).map_err(|error| unknown(&tree, error))?;
        validate_receipt(
            &receipt,
            &self.receipt.install_id,
            &self.prefix,
            &plan.selected.version().to_string(),
            &plan.target,
        )
        .map_err(|error| unknown(&tree, error))?;
        if receipt.archive_sha256 != plan.sha256 {
            return Err(Failure::integrity(format!(
                "archive checksum changed for {}",
                plan.selected.canonical()
            )));
        }
        Ok(())
    }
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
        return manager.refusal.map_or(Ok(()), Err);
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
        Ok(install) => install.refusal.map_or(Ok(()), Err),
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
            refusal: Some(Failure {
                next: vec![format!("{} upgrade", shell_quote(&display_path(&public)))],
                ..Failure::new(
                    Code::StaleInstall,
                    "upgrade the user default through the public launcher",
                )
            }),
        });
    }
    let versions = directory
        .parent()
        .filter(|path| path.file_name() == Some(OsStr::new("versions")))
        .ok_or("executable is outside an installer generation")?;
    let prefix = versions.parent().ok_or("missing install prefix")?;
    let label = version
        .parse::<Tag>()
        .map_err(|_| "invalid installed version")?;
    if executable.file_name() != Some(OsStr::new("hirsel"))
        || directory.file_name().and_then(OsStr::to_str)
            != Some(label.version().to_string().as_str())
    {
        return Err("executable, registration and generation disagree".into());
    }
    if forbidden_prefix(prefix) || prefix.canonicalize().as_deref().ok() != Some(prefix) {
        return Err("invalid or nonphysical install prefix".into());
    }
    for path in [prefix, versions, directory, &prefix.join("bin")] {
        owned(path, true)?;
    }
    let image = owned(executable, false)?;
    if !same_inode(&image, executable_metadata) {
        return Err("running executable was replaced".into());
    }
    let public = prefix.join("bin/hirsel");
    if owned_link(&public)? != Path::new("../current/hirsel") {
        return Err("public link is not ../current/hirsel".into());
    }
    let current = owned_link(&prefix.join("current"))?;
    let active_label = current
        .strip_prefix("versions")
        .ok()
        .and_then(Path::to_str)
        .and_then(|value| value.parse::<Tag>().ok())
        .filter(|tag| {
            current.as_os_str()
                == Path::new("versions")
                    .join(tag.version().to_string())
                    .as_os_str()
        })
        .ok_or("current is not one relative versions/<version> link")?;
    let active_root = prefix.join(&current);
    owned(&active_root, true)?;
    let active_image = owned(&active_root.join("hirsel"), false)?;
    let active = label == active_label;
    if active && !same_inode(&image, &active_image) {
        return Err("active executable does not match the running image".into());
    }
    let receipt_path = directory.join(RECEIPT);
    let manager_dir = prefix.join(STATE);
    let receipt = read_optional_owned::<Receipt>(&receipt_path)?;
    let Some(receipt) = receipt else {
        if !active
            || !recognized_build
            || !matches!(manager_dir.symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound)
        {
            return Err("missing installer receipt".into());
        }
        return Ok(refused(
            Method::LegacyStandalone,
            Some(prefix.to_owned()),
            Failure::new(
                Code::UnownedPrefix,
                "legacy standalone installation requires enrollment by install.sh",
            ),
            vec![install_command(prefix)],
        ));
    };
    owned(&manager_dir, true)?;
    let owner: Owner = read_owned(&manager_dir.join("owner.json"))?;
    if owner.v != 1 || !valid_hex(&owner.install_id, 32) {
        return Err("invalid installer owner record".into());
    }
    validate_receipt(&receipt, &owner.install_id, prefix, version, target)?;
    if !active {
        let active_receipt: Receipt = read_owned(&active_root.join(RECEIPT))?;
        validate_receipt(
            &active_receipt,
            &owner.install_id,
            prefix,
            &active_label.version().to_string(),
            target,
        )?;
    }
    let refusal = (!active).then(|| Failure {
        next: vec![format!("{} upgrade", shell_quote(&display_path(&public)))],
        ..Failure::new(Code::StaleInstall, "running generation is inactive")
    });
    Ok(Install {
        method: Method::Standalone,
        prefix: Some(prefix.into()),
        commit: None,
        receipt: Some((receipt_path, receipt)),
        refusal,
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

fn owned_link(path: &Path) -> std::result::Result<PathBuf, String> {
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_symlink() && meta.uid() == rustix::process::geteuid().as_raw())
    {
        return Err(format!("invalid installer link at {}", display_path(path)));
    }
    fs::read_link(path).map_err(|_| format!("cannot read installer link at {}", display_path(path)))
}

fn read_optional_owned<T: DeserializeOwned>(path: &Path) -> std::result::Result<Option<T>, String> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => read_owned(path).map(Some),
    }
}

fn read_owned<T: DeserializeOwned>(path: &Path) -> std::result::Result<T, String> {
    read_record(path, true).map_err(|_| format!("cannot validate {}", display_path(path)))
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
        refusal: Some(Failure { next, ..failure }),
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
