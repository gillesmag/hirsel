use crate::store::commit_work;
use ring::hmac;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// This store's Mac key: 32 random bytes in the user's state directory,
/// outside every cache, so a cache copied from elsewhere fails its Mac.
#[derive(Clone)]
pub(crate) struct Key(Arc<hmac::Key>);

impl Key {
    /// The key at `path`, created on first use. Only its creation is synced.
    pub(crate) fn at(path: &Path) -> io::Result<Self> {
        static KEYS: LazyLock<Mutex<rustc_hash::FxHashMap<PathBuf, Key>>> =
            LazyLock::new(Default::default);
        let mut keys = KEYS.lock().unwrap();
        if let Some(key) = keys.get(path) {
            return Ok(key.clone());
        }
        let key = Self::of(&load_or_create(path)?);
        keys.insert(path.to_owned(), key.clone());
        Ok(key)
    }

    /// The user's store key: `$XDG_STATE_HOME/hirsel/store.key`, else
    /// `$HOME/.local/state/hirsel/store.key`.
    pub(crate) fn user() -> io::Result<Self> {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".local/state"))
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "the store key needs XDG_STATE_HOME or HOME to be an absolute path",
                )
            })?;
        Self::at(&state.join("hirsel/store.key"))
    }

    /// The key of a product's packs: a store made to be copied, installed
    /// and read by other users, so no secret can vouch for it. Its key is
    /// public, and its trust is its filesystem's; the Mac still refuses a
    /// pack damaged or cut short.
    pub(crate) fn product() -> Self {
        static PRODUCT: LazyLock<Key> =
            LazyLock::new(|| Key::of(&Sha256::digest(b"hirsel.product-packs.v1").into()));
        PRODUCT.clone()
    }

    pub(crate) fn of(bytes: &[u8; 32]) -> Self {
        Self(Arc::new(hmac::Key::new(hmac::HMAC_SHA256, bytes)))
    }

    pub(super) fn sign(&self, root: &[u8; 32]) -> [u8; 32] {
        hmac::sign(&self.0, root).as_ref().try_into().unwrap()
    }

    /// The address that names this very key (keys are interned per path);
    /// no other key has it while this one lives.
    pub(super) fn address(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(super) fn verifies(&self, root: &[u8; 32], tag: &[u8]) -> bool {
        hmac::verify(&self.0, root, tag).is_ok()
    }
}

fn load_or_create(path: &Path) -> io::Result<[u8; 32]> {
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let read = |path: &Path| -> io::Result<[u8; 32]> {
        let bytes = fs::read(path)?;
        bytes.as_slice().try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the store key holds {} bytes, not 32", bytes.len()),
            )
        })
    };
    match read(path) {
        Ok(key) => return Ok(key),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(named(error)),
    }
    let parent = path.parent().expect("the store key has a directory");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(named)?;
    let mut key = [0; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut key)
        .map_err(|_| named(io::Error::other("no random bytes for the store key")))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".store.key-")
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(parent)
        .map_err(named)?;
    staged.write_all(&key).map_err(named)?;
    commit_work::sync(staged.as_file()).map_err(named)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "durable publish by hand: commit_work::sync syncs the key and its directory per the Store's sync setting"
    )]
    match staged.persist_noclobber(path) {
        Ok(_) => File::open(parent)
            .and_then(|dir| commit_work::sync(&dir))
            .map_err(named)?,
        // Another process created it first; its key is the store's.
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            key = read(path).map_err(named)?
        }
        Err(error) => return Err(named(error.error)),
    }
    Ok(key)
}
