use super::super::signer::keys::{self, Key};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_cli_args::agent_contract::{Refusal, Result};
use hirsel_core_net::mldsa65;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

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

fn recovery_code(seed: &[u8; 32]) -> String {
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
}

impl Paths {
    pub(in crate::registry_publish) fn for_scope(scope: &str) -> Option<Self> {
        let base = super::super::signer::data_home()?.join("hirsel");
        let file = scope.replace('/', "_");
        Some(Self {
            owner: base.join("keys").join(&file),
            recovery: base.join("recovery").join(format!("{file}.txt")),
        })
    }

    pub(super) fn owner(&self, dry_run: bool) -> Result<Key> {
        load_or_make(
            &self.owner,
            dry_run,
            |bytes| {
                let key = keys::parse(bytes, &self.owner.display().to_string()).ok()?;
                matches!(&key, Key::MlDsa65 { .. }).then_some(key)
            },
            |seed| {
                format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                    BASE64.encode(&*mldsa65::document(seed))
                )
            },
        )
    }

    pub(super) fn recovery(&self, dry_run: bool) -> Result<Key> {
        load_or_make(
            &self.recovery,
            dry_run,
            |bytes| recovery_seed(bytes).map(Key::mldsa65),
            recovery_code,
        )
    }
}

fn read_private(path: &Path) -> io::Result<Option<Vec<u8>>> {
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
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(io::Error::other("oversized enrollment key file"));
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
        read_private(path)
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
    let mut seed = [0; 32];
    SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| Refusal::internal("the host has no randomness for enrollment"))?;
    if !dry_run {
        let directory = path.parent().expect("enrollment key directory");
        std::fs::create_dir_all(directory).map_err(io_error)?;
        let mut file = tempfile::NamedTempFile::new_in(directory).map_err(io_error)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(io_error)?;
        file.write_all(encode(&seed).as_bytes()).map_err(io_error)?;
        file.as_file().sync_all().map_err(io_error)?;
        match file.persist_noclobber(path) {
            Ok(_) => File::open(directory)
                .and_then(|dir| dir.sync_all())
                .map_err(io_error)?,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                return read()?.ok_or_else(|| Refusal::internal("the enrollment key disappeared"));
            }
            Err(error) => return Err(io_error(error.error)),
        }
    }
    Ok(Key::mldsa65(seed))
}
