use super::super::contract::{Refusal, Result};
use super::super::signer::keys::{self, Key};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_core_net::mldsa65;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

use super::Prepared;

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

pub(super) fn base32(bytes: &[u8]) -> String {
    let mut text = String::new();
    let mut bits = 0u16;
    let mut pending = 0;
    for byte in bytes {
        bits = (bits << 8) | u16::from(*byte);
        pending += 8;
        while pending >= 5 {
            pending -= 5;
            text.push(BASE32[usize::from((bits >> pending) & 31)] as char);
        }
    }
    if pending > 0 {
        text.push(BASE32[usize::from((bits << (5 - pending)) & 31)] as char);
    }
    text
}

pub(super) fn recovery_code(seed: &[u8; 32]) -> String {
    let tag = b"hirsel.recovery-check.v1";
    let mut hash = Sha256::new();
    hash.update((tag.len() as u64).to_le_bytes());
    hash.update(tag);
    hash.update((seed.len() as u64).to_le_bytes());
    hash.update(seed);
    format!("{}-{}\n", base32(seed), &base32(&hash.finalize())[..4])
}

fn recovery_seed(code: &[u8]) -> Option<[u8; 32]> {
    let mut seed = [0; 32];
    let mut bits = 0u16;
    let mut pending = 0;
    for (byte, ch) in code.get(..52)?.iter().enumerate() {
        let digit = BASE32.iter().position(|candidate| candidate == ch)?;
        bits = (bits << 5) | digit as u16;
        pending += 5;
        if pending >= 8 {
            pending -= 8;
            seed[(byte * 5 + 5) / 8 - 1] = (bits >> pending) as u8;
        }
    }
    (recovery_code(&seed).trim_end().as_bytes() == code.trim_ascii_end()).then_some(seed)
}

pub(in crate::registry_publish) struct Paths {
    pub(in crate::registry_publish) owner: PathBuf,
    pub(in crate::registry_publish) recovery: PathBuf,
    prepared: PathBuf,
}

impl Paths {
    pub(in crate::registry_publish) fn for_scope(scope: &str) -> Option<Self> {
        let base = super::super::signer::data_home()?.join("hirsel");
        let file = scope.replace('/', "_");
        Some(Self {
            owner: base.join("keys").join(&file),
            recovery: base.join("recovery").join(format!("{file}.txt")),
            prepared: base.join("enrollments-v1").join(format!("{file}.json")),
        })
    }

    pub(in crate::registry_publish) fn prepared(&self) -> Result<Option<Prepared>> {
        read_private(&self.prepared, super::super::METADATA_LIMIT as u64)
            .map_err(Refusal::internal)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|_| Refusal::usage("invalid prepared enrollment file"))
            })
            .transpose()
    }

    pub(in crate::registry_publish) fn prepare(
        &self,
        plan: &Prepared,
        keys: &NewKeys,
    ) -> Result<()> {
        let bytes = serde_json::to_string(plan).map_err(Refusal::internal)?;
        if bytes.len() > super::super::METADATA_LIMIT {
            return Err(Refusal::usage(
                "the prepared enrollment exceeds the metadata limit",
            ));
        }
        for (path, requested) in [
            (&self.prepared, true),
            (&self.owner, keys.owner.is_some()),
            (&self.recovery, keys.recovery.is_some()),
        ] {
            if requested {
                match path.symlink_metadata() {
                    Ok(_) => {
                        return Err(Refusal::usage(format!(
                            "{} already exists; enrollment will not replace it",
                            path.display()
                        )));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(Refusal::internal(error)),
                }
            }
        }
        keys.write(self)?;
        write_seed(&self.prepared, &bytes)
    }
}

#[derive(Default)]
pub(in crate::registry_publish) struct NewKeys {
    pub(in crate::registry_publish) owner: Option<Key>,
    pub(in crate::registry_publish) recovery: Option<Key>,
}

impl NewKeys {
    pub(in crate::registry_publish) fn generate(owner: bool, recovery: bool) -> Result<Self> {
        let generate = |requested: bool| requested.then(|| seed().map(Key::mldsa65)).transpose();
        Ok(Self {
            owner: generate(owner)?,
            recovery: generate(recovery)?,
        })
    }

    pub(in crate::registry_publish) fn any(&self) -> bool {
        self.owner.is_some() || self.recovery.is_some()
    }

    fn write(&self, paths: &Paths) -> Result<()> {
        if let Some(Key::MlDsa65 { seed, .. }) = &self.owner {
            write_seed(&paths.owner, &Zeroizing::new(owner_pem(seed)))?;
        }
        if let Some(Key::MlDsa65 { seed, .. }) = &self.recovery {
            write_seed(&paths.recovery, &Zeroizing::new(recovery_code(seed)))?;
        }
        Ok(())
    }
}

pub(super) fn read_owner(path: &Path) -> Result<Key> {
    let bytes = read_private(path, 4096)
        .map_err(Refusal::internal)?
        .ok_or_else(|| {
            Refusal::usage(format!("{}: prepared owner key is missing", path.display()))
        })?;
    keys::parse(&bytes, &path.display().to_string()).map_err(Refusal::usage)
}

fn read_private(path: &Path, limit: u64) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o777 != 0o600 {
        return Err(io::Error::other("expected a regular mode-0600 file"));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("oversized enrollment file"));
    }
    Ok(Some(bytes))
}

fn load_or_make(
    path: &Path,
    dry_run: bool,
    decode: impl Fn(&[u8]) -> Option<Key>,
    encode: impl FnOnce(&[u8; 32]) -> String,
) -> Result<Key> {
    let io_error = |error| Refusal::internal(format!("{}: {error}", path.display()));
    let read = || {
        read_private(path, 4096)
            .map_err(io_error)?
            .map(|bytes| {
                decode(&bytes).ok_or_else(|| {
                    Refusal::usage(format!(
                        "{}: invalid ML-DSA-65 enrollment key",
                        path.display()
                    ))
                })
            })
            .transpose()
    };
    if let Some(key) = read()? {
        return Ok(key);
    }
    let seed = seed()?;
    if !dry_run {
        let directory = path.parent().expect("enrollment key directory");
        std::fs::create_dir_all(directory).map_err(io_error)?;
        let mut file = tempfile::NamedTempFile::new_in(directory).map_err(io_error)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(io_error)?;
        file.write_all(encode(&seed).as_bytes()).map_err(io_error)?;
        let (_, staged) = file.into_parts();
        match hirsel_durable_publish::durable_publish_new(&staged, path) {
            Ok(()) => drop(staged.keep().map_err(|e| io_error(e.error))?),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return read()?.ok_or_else(|| Refusal::internal("the enrollment key disappeared"));
            }
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(Key::mldsa65(seed))
}

pub(super) fn seed() -> Result<[u8; 32]> {
    let mut seed = [0; 32];
    SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| Refusal::internal("the host has no randomness for enrollment"))?;
    Ok(seed)
}

pub(super) fn owner_pem(seed: &[u8; 32]) -> String {
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64.encode(&*mldsa65::document(seed))
    )
}

pub(in crate::registry_publish) fn recovery_key(path: &Path) -> Result<Key> {
    let refusal =
        || Refusal::usage("cannot read a valid checksummed recovery code from --code-file");
    let bytes = read_private(path, 4096)
        .map_err(|_| refusal())?
        .ok_or_else(refusal)?;
    recovery_seed(&bytes).map(Key::mldsa65).ok_or_else(refusal)
}

pub(super) fn write_seed(path: &Path, text: &str) -> Result<()> {
    let refuse = |error| Refusal::internal(format!("{}: {error}", path.display()));
    let directory = path.parent().expect("private key directory");
    let mut created = Vec::new();
    for ancestor in directory.ancestors() {
        match ancestor.metadata() {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => created.push(ancestor),
            Err(error) => return Err(refuse(error)),
        }
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .map_err(refuse)?;
    for path in created {
        hirsel_durable_publish::sync_dir(path.parent().expect("absolute data home"))
            .map_err(refuse)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(refuse)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(refuse)?;
    file.write_all(text.as_bytes()).map_err(refuse)?;
    let (_, staged) = file.into_parts();
    hirsel_durable_publish::durable_publish_new(&staged, path).map_err(refuse)?;
    staged.keep().map(drop).map_err(|e| refuse(e.error))
}

pub(in crate::registry_publish) struct RecoveryOwner {
    pub(in crate::registry_publish) key: Key,
    pending: Option<PathBuf>,
    final_path: PathBuf,
    _guard: Option<File>,
}

impl Paths {
    fn recovery_path(&self) -> PathBuf {
        let name = self
            .owner
            .file_name()
            .and_then(|name| name.to_str())
            .expect("ASCII scope filename");
        self.owner.with_file_name(format!(".{name}.recovering"))
    }

    pub(in crate::registry_publish) fn pending_recovery_subject(
        &self,
    ) -> Result<Option<serde_json::Value>> {
        let path = self.recovery_path();
        read_private(&path, 4096)
            .map_err(Refusal::internal)?
            .map(|bytes| {
                keys::parse(&bytes, "pending recovery owner")
                    .map(|key| key.subject())
                    .map_err(Refusal::internal)
            })
            .transpose()
    }

    pub(in crate::registry_publish) fn recovery_owner(
        &self,
        dry_run: bool,
    ) -> Result<RecoveryOwner> {
        let pending = self.recovery_path();
        let name = self
            .owner
            .file_name()
            .and_then(|name| name.to_str())
            .expect("ASCII scope filename");
        let guard = if dry_run {
            None
        } else {
            let directory = self.owner.parent().expect("scope key directory");
            std::fs::create_dir_all(directory).map_err(Refusal::internal)?;
            let lock = self.owner.with_file_name(format!(".{name}.recovery-lock"));
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                .open(lock)
                .map_err(Refusal::internal)?;
            if !file.metadata().map_err(Refusal::internal)?.is_file() {
                return Err(Refusal::usage("recovery needs a regular key-store lock"));
            }
            file.lock().map_err(Refusal::internal)?;
            Some(file)
        };
        if self.owner.symlink_metadata().is_ok() {
            return Err(Refusal::usage(
                "the key store already holds a key for this scope",
            ));
        }
        let key = load_or_make(
            &pending,
            dry_run,
            |bytes| {
                keys::parse(bytes, "pending recovery owner")
                    .ok()
                    .filter(|key| matches!(key, Key::MlDsa65 { .. }))
            },
            owner_pem,
        )?;
        Ok(RecoveryOwner {
            key,
            pending: (!dry_run).then_some(pending),
            final_path: self.owner.clone(),
            _guard: guard,
        })
    }
}

impl RecoveryOwner {
    pub(in crate::registry_publish) fn install(self) -> Result<()> {
        if let Some(pending) = self.pending {
            let directory = File::open(self.final_path.parent().expect("scope key directory"))
                .map_err(Refusal::internal)?;
            #[expect(
                clippy::disallowed_methods,
                reason = "durable_publish_new by hand: the link refuses an existing owner key and the directory is synced before the pending name goes"
            )]
            std::fs::hard_link(&pending, &self.final_path).map_err(Refusal::internal)?;
            directory.sync_all().map_err(Refusal::internal)?;
            std::fs::remove_file(pending).map_err(Refusal::internal)?;
            directory.sync_all().map_err(Refusal::internal)?;
        }
        Ok(())
    }
}
