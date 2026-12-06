//! Sealed state contains only public keys and ciphertext. Recovery replaces the
//! system credential around the same root, preserving every live generation.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hirsel_core_ids::hex;
use hirsel_core_net::host_envelope::{self as envelope, Key, PrivateBytes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
#[path = "host/sealing.rs"]
mod host_key;
use host_key::Credential;

pub(crate) const FLEET_WORKER: &str = "fleet_bucket";
pub(crate) const FLEET_CONTROL: &str = "fleet_control_write";

fn archive_name(name: &str) -> bool {
    hirsel_core_net::secret_rights::ArchiveRole::ALL
        .iter()
        .any(|role| role.name() == name)
}

pub(crate) fn is_host_reserved(name: &str) -> bool {
    matches!(name, FLEET_WORKER | FLEET_CONTROL) || archive_name(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostStatus {
    pub mode: &'static str,
    pub recipient: String,
    pub recovery: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SecretMeta {
    pub generation: u64,
}

const RECOVERY: &str = "hirsel host recovery v1";

#[derive(Debug)]
pub(crate) struct HostSealRefused(Option<String>);

impl std::fmt::Display for HostSealRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(detail) => write!(f, "HostSealRefused: {detail}"),
            None => f.write_str("HostSealRefused"),
        }
    }
}
impl std::error::Error for HostSealRefused {}
pub(crate) fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, HostSealRefused(None))
}
pub(crate) fn refused_detail(detail: String) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        HostSealRefused(Some(detail)),
    )
}
pub(crate) fn is_refused(err: &io::Error) -> bool {
    err.get_ref()
        .is_some_and(|inner| inner.is::<HostSealRefused>())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    recipient: Key,
    recovery: Key,
    escrow: Vec<u8>,
    credential: Credential,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Value {
    generation: u64,
    blob: String,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(File::open(path)?).map_err(|_| refused())
}

fn publish<T: Serialize>(
    path: &Path,
    value: &T,
    verify: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let dir = path.parent().unwrap();
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut staged, value)?;
    verify(staged.path())?;
    let (_, staged) = staged.into_parts();
    hirsel_host_tools::durable_publish(&staged, path)?;
    staged.keep().map(drop).map_err(|e| e.error)
}

impl Host {
    fn open(&self, config: Option<&Path>) -> io::Result<PrivateBytes> {
        let root = self.credential.open(config)?;
        if public(&root)? != self.recipient {
            return Err(refused());
        }
        Ok(root)
    }
}

/// A sealing root kept on disk only under this host's key (and its TPM2 when present),
/// for a record that must outlive the process that drew the root.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SealedRoot(Credential);

impl SealedRoot {
    pub(crate) fn seal(root: &[u8], config: &Path) -> io::Result<Self> {
        Credential::seal(root, Some(config)).map(Self)
    }
    pub(crate) fn open(&self, config: &Path) -> io::Result<PrivateBytes> {
        self.0.open(Some(config))
    }
}

pub(crate) fn public(root: &[u8]) -> io::Result<Key> {
    envelope::public(&envelope::derive(root, b"secret recipient")).map_err(|_| refused())
}

pub(crate) struct Vault {
    dir: PathBuf,
    config: Option<PathBuf>,
}

impl Vault {
    pub(crate) fn at(state: &Path) -> Self {
        Self {
            dir: state.join("sealed"),
            config: state
                .canonicalize()
                .ok()
                .filter(|path| path == Path::new(crate::launcher::up::STATE))
                .map(|_| PathBuf::from(crate::launcher::up::KEY_CONFIG)),
        }
    }
    pub(crate) fn staging(state: &Path, config: &Path) -> Self {
        Self {
            config: Some(config.to_owned()),
            ..Self::at(state)
        }
    }
    fn host(&self) -> io::Result<Host> {
        read(&self.dir.join("host"))
    }
    fn lock(&self) -> io::Result<File> {
        let dir = File::open(&self.dir)?;
        dir.lock()?;
        Ok(dir)
    }
    pub(crate) fn init(&self, recipient: Key) -> io::Result<()> {
        self.init_root(recipient, &envelope::fresh()[..])
    }

    pub(crate) fn init_root(&self, recipient: Key, root: &[u8]) -> io::Result<()> {
        crate::launcher::private_dir(self.dir.clone())?;
        let _lock = self.lock()?;
        crate::launcher::private_dir(self.dir.join("values"))?;
        let path = self.dir.join("host");
        if path.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let host = Host {
            recipient: public(root)?,
            recovery: recipient,
            escrow: envelope::encrypt(&recipient, RECOVERY, root).map_err(|_| refused())?,
            credential: Credential::seal(root, self.config.as_deref())?,
        };
        publish(&path, &host, |at| {
            read::<Host>(at)?.open(self.config.as_deref()).map(drop)
        })?;
        File::open(self.dir.parent().unwrap())?.sync_all()
    }

    pub(crate) fn recover(&self, key: &[u8]) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut host = self.host()?;
        if envelope::public(key).map_err(|_| refused())? != host.recovery {
            return Err(refused());
        }
        let root = envelope::decrypt(key, RECOVERY, &host.escrow).map_err(|_| refused())?;
        if public(&root)? != host.recipient {
            return Err(refused());
        }
        host.credential = Credential::seal(&root, self.config.as_deref())?;
        publish(&self.dir.join("host"), &host, |at| {
            read::<Host>(at)?.open(self.config.as_deref()).map(drop)
        })
    }
    pub(crate) fn host_status(&self) -> io::Result<HostStatus> {
        let host = self.host()?;
        host.open(self.config.as_deref())?;
        Ok(HostStatus {
            mode: host.credential.mode(),
            recipient: hex::encode(&host.recipient),
            recovery: hex::encode(&host.recovery),
        })
    }

    pub(crate) fn status(&self) -> io::Result<String> {
        let status = self.host_status()?;
        Ok(format!(
            "seal={} recipient={} recovery={}",
            status.mode, status.recipient, status.recovery
        ))
    }

    /// List installed application sealed secret metadata without decrypting or exposing values.
    pub(crate) fn inventory(&self) -> io::Result<(HostStatus, BTreeMap<String, SecretMeta>)> {
        let status = self.host_status()?;
        let mut secrets = BTreeMap::new();
        let values_dir = self.dir.join("values");
        if !values_dir.try_exists()? {
            return Ok((status, secrets));
        }
        for entry in fs::read_dir(&values_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !hirsel_core_net::SecretSource::valid_sealed_name(name) {
                continue;
            }
            let value: Value = read(&entry.path())?;
            if value.generation == 0 || value.blob.is_empty() {
                return Err(refused());
            }
            secrets.insert(
                name.to_owned(),
                SecretMeta {
                    generation: value.generation,
                },
            );
        }
        Ok((status, secrets))
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        validate(name)?;
        Ok(self.dir.join("values").join(name))
    }
    fn open_value(root: &[u8], name: &str, value: &Value) -> io::Result<PrivateBytes> {
        let blob = STANDARD.decode(&value.blob).map_err(|_| refused())?;
        envelope::decrypt(
            &envelope::derive(root, b"secret recipient"),
            &purpose(name, value.generation),
            &blob,
        )
        .map_err(|_| refused())
    }
    pub(crate) fn open_envelope(&self, name: &str, bytes: &[u8]) -> io::Result<PrivateBytes> {
        validate(name)?;
        let value: Value = serde_json::from_slice(bytes).map_err(|_| refused())?;
        Self::open_value(&self.host()?.open(self.config.as_deref())?, name, &value)
    }
    pub(crate) fn resolve(&self, name: &str) -> io::Result<PrivateBytes> {
        if archive_name(name) {
            return Err(refused());
        }
        let path = self.path(name)?;
        Self::open_value(
            &self.host()?.open(self.config.as_deref())?,
            name,
            &read(&path)?,
        )
    }
    pub(crate) fn catalog_inspector(&self) -> io::Result<Option<PrivateBytes>> {
        let name = hirsel_core_net::secret_rights::ArchiveRole::Inspect.name();
        let path = self.path(name)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        let value: Value = read(&path)?;
        let host = self.host()?;
        let root = host.open(self.config.as_deref())?;
        let material = Self::open_value(&root, name, &value)?;
        let inspector = crate::operator_cli::bucket_access_key(&material)?;
        let seat = self.resolve(FLEET_WORKER)?;
        if inspector == crate::operator_cli::bucket_access_key(&seat)? {
            return Err(refused());
        }
        for role in hirsel_core_net::secret_rights::ArchiveRole::ALL {
            if role == hirsel_core_net::secret_rights::ArchiveRole::Inspect {
                continue;
            }
            let role_path = self.path(role.name())?;
            if role_path.try_exists()? {
                let other = Self::open_value(&root, role.name(), &read(&role_path)?)?;
                if inspector == crate::operator_cli::bucket_access_key(&other)? {
                    return Err(refused());
                }
            }
        }
        Ok(Some(material))
    }

    pub(crate) fn catalog_archive_roles(
        &self,
    ) -> io::Result<Option<crate::operator::ArchiveRoles>> {
        use hirsel_core_net::secret_rights::ArchiveRole;
        let recipient = self.recipient()?;
        let seat = self.resolve(FLEET_WORKER)?;
        let seat_id = crate::operator_cli::bucket_access_key(&seat)?;
        let mut principals = std::collections::BTreeSet::from([seat_id.to_owned()]);
        let mut handle = |role: ArchiveRole| -> Option<crate::operator::ArchiveGrantHandle> {
            let value: Value = read(&self.path(role.name()).ok()?).ok()?;
            let handle = crate::operator::ArchiveGrantHandle {
                recipient: recipient.to_vec(),
                generation: value.generation,
            };
            let material = self.archive_grant(role, &handle).ok()?;
            let principal = crate::operator_cli::bucket_access_key(&material).ok()?;
            principals.insert(principal.to_owned()).then_some(handle)
        };
        Ok((|| {
            Some(crate::operator::ArchiveRoles {
                read: handle(ArchiveRole::Read)?,
                write: handle(ArchiveRole::Write)?,
                expire: handle(ArchiveRole::Expire)?,
            })
        })())
    }

    pub(crate) fn archive_grant(
        &self,
        role: hirsel_core_net::secret_rights::ArchiveRole,
        handle: &crate::operator::ArchiveGrantHandle,
    ) -> io::Result<PrivateBytes> {
        let host = self.host()?;
        let root = host.open(self.config.as_deref())?;
        if host.recipient.as_slice() != handle.recipient || handle.generation == 0 {
            return Err(refused());
        }
        let value: Value = read(&self.path(role.name())?)?;
        if value.generation != handle.generation {
            return Err(refused());
        }
        let material = Self::open_value(&root, role.name(), &value)?;
        crate::operator_cli::bucket_access_key(&material)?;
        Ok(material)
    }

    pub(crate) fn edge_export(&self, generation: u32, recipient: &Key) -> io::Result<Vec<u8>> {
        let name = format!("edge.{generation}");
        let key = envelope::derive(
            &self.host()?.open(self.config.as_deref())?,
            format!("certs@1 edge kek generation {generation}").as_bytes(),
        );
        encrypt(&name, 1, recipient, &key)
    }
    pub(crate) fn recovery_recipient(&self) -> io::Result<Key> {
        let host = self.host()?;
        host.open(self.config.as_deref())?;
        Ok(host.recovery)
    }

    pub(crate) fn fleet_worker_envelope(&self, recipient: &Key) -> io::Result<Vec<u8>> {
        let bytes = self.resolve(FLEET_WORKER)?;
        encrypt(FLEET_WORKER, 1, recipient, &bytes)
    }

    pub(crate) fn worker_attached(&self) -> io::Result<bool> {
        self.dir.join("worker-attached").try_exists()
    }

    pub(crate) fn attach_worker(&self, bytes: &[u8]) -> io::Result<()> {
        match self.install(FLEET_WORKER, bytes, false) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // A restart may replay the exact grant after installing the value.
                let saved: Value = read(&self.path(FLEET_WORKER)?)?;
                let received: Value = serde_json::from_slice(bytes).map_err(|_| refused())?;
                let root = self.host()?.open(self.config.as_deref())?;
                if saved.generation != received.generation
                    || Self::open_value(&root, FLEET_WORKER, &saved)?[..]
                        != Self::open_value(&root, FLEET_WORKER, &received)?[..]
                {
                    return Err(refused());
                }
            }
            Err(error) => return Err(error),
        }
        let marker = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join("worker-attached"))?;
        marker.sync_all()?;
        File::open(&self.dir)?.sync_all()
    }

    pub(crate) fn recipient(&self) -> io::Result<Key> {
        let host = self.host()?;
        host.open(self.config.as_deref())?;
        Ok(host.recipient)
    }

    pub(crate) fn next(&self, name: &str, rotate: bool) -> io::Result<u64> {
        let path = self.path(name)?;
        if rotate {
            if edge_number(name).is_some() {
                return Err(io::Error::other("edge generation is immutable"));
            }
            let previous: Value = read(&path)?;
            previous.generation.checked_add(1).ok_or_else(refused)
        } else if path.try_exists()? {
            Err(io::ErrorKind::AlreadyExists.into())
        } else {
            Ok(1)
        }
    }
    pub(crate) fn install(&self, name: &str, bytes: &[u8], rotate: bool) -> io::Result<u64> {
        let path = self.path(name)?;
        let value: Value = serde_json::from_slice(bytes).map_err(|_| refused())?;
        let _lock = self.lock()?;
        if self.next(name, rotate)? != value.generation {
            return Err(refused());
        }
        let root = self.host()?.open(self.config.as_deref())?;
        if rotate {
            Self::open_value(&root, name, &read(&path)?)?;
        }
        publish(&path, &value, |at| {
            let opened = Self::open_value(&root, name, &read(at)?)?;
            if opened.is_empty()
                || opened.len() > MAX_VALUE
                || edge_number(name).is_some() && opened.len() != 32
            {
                return Err(refused());
            }
            Ok(())
        })?;
        Ok(value.generation)
    }
}

pub(crate) const MAX_VALUE: usize = hirsel_core_net::secret_rights::MAX_LEN - 16;

pub(crate) fn edge_number(name: &str) -> Option<u32> {
    let n: u32 = name.strip_prefix("edge.")?.parse().ok()?;
    (name == format!("edge.{n}")).then_some(n)
}

fn validate(name: &str) -> io::Result<()> {
    if !hirsel_core_net::SecretSource::valid_sealed_name(name) && edge_number(name).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sealed name",
        ));
    }
    Ok(())
}
fn purpose(name: &str, generation: u64) -> String {
    format!("secret {name} generation {generation}")
}

pub(crate) fn encrypt(
    name: &str,
    generation: u64,
    recipient: &Key,
    plain: &[u8],
) -> io::Result<Vec<u8>> {
    validate(name)?;
    if plain.is_empty() || plain.len() > MAX_VALUE || generation == 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let blob =
        envelope::encrypt(recipient, &purpose(name, generation), plain).map_err(|_| refused())?;
    Ok(serde_json::to_vec(&Value {
        generation,
        blob: STANDARD.encode(blob),
    })?)
}
