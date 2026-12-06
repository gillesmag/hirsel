//! Private invitation files and the founder's unclaimed slots.
use super::{now_seconds, random, refused};
use crate::operator_cli::context;
use hirsel_core_net::mldsa65;
use ring::hmac;
use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

const MAGIC: &[u8; 8] = b"HOPAIR02";
const TTL: Duration = Duration::from_secs(120);
const SLOTS: usize = 32;
const FILE_LEN: usize = MAGIC.len() + 16 + 8 + mldsa65::KEY_LEN + 32;

pub(crate) struct Invitation {
    pub(super) slot: [u8; 16],
    pub(super) expires: u64,
    pub(super) founder: Vec<u8>,
    secret: Zeroizing<[u8; 32]>,
}

impl Invitation {
    pub(super) fn mac_key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, &self.secret[..])
    }

    pub(crate) fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(FILE_LEN));
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&self.slot);
        bytes.extend_from_slice(&self.expires.to_le_bytes());
        bytes.extend_from_slice(&self.founder);
        bytes.extend_from_slice(&self.secret[..]);
        bytes
    }

    pub(crate) fn read(input: impl Read) -> io::Result<Self> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(FILE_LEN + 1));
        input.take(FILE_LEN as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if bytes.len() != FILE_LEN || !bytes.starts_with(MAGIC) {
            return Err(refused());
        }
        let (header, secret) = bytes.split_at(FILE_LEN - 32);
        Ok(Self {
            slot: header[8..24].try_into().unwrap(),
            expires: u64::from_le_bytes(header[24..32].try_into().unwrap()),
            founder: header[32..].into(),
            secret: Zeroizing::new(secret.try_into().unwrap()),
        })
    }

    pub(crate) fn open(path: &Path) -> io::Result<(Self, File)> {
        let path = std::path::absolute(path)?;
        let directory = private_parent(&path)?;
        let file = context::read_private(&path)?;
        drop(directory);
        if file.metadata()?.mode() & 0o7777 != 0o600 {
            return Err(refused());
        }
        Ok((Self::read(&file)?, file))
    }

    pub(crate) fn save(&self, path: &Path) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let dir = path.parent().ok_or_else(refused)?;
        let directory = private_parent(&path)?;
        directory.lock()?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        staged
            .as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        staged.write_all(&self.encode())?;
        let (_, staged) = staged.into_parts();
        hirsel_host_tools::durable_publish_new(&staged, &path)?;
        staged.keep().map(drop).map_err(|e| e.error)
    }
}

fn private_parent(path: &Path) -> io::Result<File> {
    context::trusted_path(path, crate::operator::operator_uid()).map_err(io::Error::other)?;
    let dir = File::open(path.parent().ok_or_else(refused)?)?;
    if dir.metadata()?.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invitation directory must not be writable by another user",
        ));
    }
    Ok(dir)
}

pub(crate) fn remove_consumed_file(path: &Path, original: File) -> io::Result<()> {
    // Serialize with publication of a new invitation at the same name.
    let directory = private_parent(path)?;
    directory.lock()?;
    let entry = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let opened = original.metadata()?;
    if entry.dev() == opened.dev() && entry.ino() == opened.ino() {
        fs::remove_file(path)?;
        directory.sync_all()?;
    }
    Ok(())
}

pub(super) struct Claim {
    pub(super) expires: u64,
    pub(super) deadline: Instant,
    secret: Box<Zeroizing<[u8; 32]>>,
}

#[derive(Default)]
pub(crate) struct Invitations(BTreeMap<[u8; 16], Claim>);

impl Invitations {
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.0.values().map(|claim| claim.deadline).min()
    }

    pub(crate) fn expire(&mut self) {
        let now = Instant::now();
        self.0.retain(|_, claim| claim.deadline > now);
    }

    pub(crate) fn issue(&mut self, founder: &[u8]) -> io::Result<Invitation> {
        self.issue_at(founder, Instant::now(), now_seconds()?)
    }

    pub(super) fn issue_at(
        &mut self,
        founder: &[u8],
        now: Instant,
        unix_seconds: u64,
    ) -> io::Result<Invitation> {
        self.0.retain(|_, claim| claim.deadline > now);
        if self.0.len() >= SLOTS {
            return Err(io::Error::other("too many unused pairing invitations"));
        }
        let slot = loop {
            let slot = random()?;
            if !self.0.contains_key(&slot) {
                break slot;
            }
        };
        let invitation = Invitation {
            slot,
            expires: unix_seconds + TTL.as_secs(),
            founder: founder.to_vec(),
            secret: Zeroizing::new(random()?),
        };
        self.0.insert(
            slot,
            Claim {
                expires: invitation.expires,
                deadline: now + TTL,
                secret: Box::new(invitation.secret.clone()),
            },
        );
        Ok(invitation)
    }

    pub(super) fn claim(&mut self, slot: &[u8; 16]) -> io::Result<Claim> {
        let claim = self.0.remove(slot).ok_or_else(refused)?;
        claim.check_live()?;
        Ok(claim)
    }
}

impl Claim {
    pub(super) fn take_verifier(&mut self) -> hmac::Key {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret[..]);
        self.secret.zeroize();
        key
    }

    pub(super) fn check_live(&self) -> io::Result<()> {
        if Instant::now() >= self.deadline || now_seconds()? >= self.expires {
            return Err(refused());
        }
        Ok(())
    }
}
