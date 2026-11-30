//! Immutable code objects, named by kind and SHA-256.
//!
//! A store holds loose objects, `<kind directory>/<name>`, and packs,
//! `packs/*.pack` (`pack`). Every store reads both. A durable store (`new`)
//! writes loose objects, each synced and named atomically ("Durable
//! publication" in docs/spec/launch.md): host, publish and supplied stores.
//! A cache store (`cache`) lives in the per-user content store, its packs
//! blobs there: it holds what `put` gives it until `commit` writes one
//! unsynced pack, and a lost or damaged object is a miss that the next build
//! writes again.

use crate::store::Store;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_pkg::package_content::Sha256Writer;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
mod pack;

/// Each cache store's packs as a resident compiler has read them, by its
/// content store and name.
pub(crate) static PACKS: crate::working_sets::Memo<PathBuf, Arc<Mutex<pack::Packs>>> =
    crate::working_sets::Memo::for_dev();

/// A launcher publish writes its recipe here until the compiling process exits.
pub const PUBLISH_RECIPE_STAGE: &str = "HIRSEL_PUBLISH_RECIPE_STAGE";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ObjectKind {
    Body,
    Annex,
    Group,
    Recipe,
    ForeignArchive,
    /// A computed constant's value (PROG-10).
    Value,
}

impl ObjectKind {
    fn directory(self) -> &'static str {
        match self {
            Self::Body => "bodies",
            Self::Annex => "annexes",
            Self::Group => "groups",
            Self::Recipe => "recipes",
            Self::ForeignArchive => "archives",
            Self::Value => "values",
        }
    }

    /// The kind's code in a pack index.
    pub fn code(self) -> u8 {
        match self {
            Self::Body => 0,
            Self::Annex => 1,
            Self::Group => 2,
            Self::Recipe => 3,
            Self::ForeignArchive => 4,
            Self::Value => 5,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Body,
            1 => Self::Annex,
            2 => Self::Group,
            3 => Self::Recipe,
            4 => Self::ForeignArchive,
            5 => Self::Value,
            _ => return None,
        })
    }

    fn domain(self) -> Option<&'static str> {
        Some(match self {
            Self::Body => hirsel_core_ir::normal::BODY_HASH_DOMAIN,
            Self::Annex => hirsel_core_ir::normal::ANNEX_HASH_DOMAIN,
            Self::Group => hirsel_core_ir::address::GROUP_HASH_DOMAIN,
            Self::Recipe => hirsel_core_ir::release_recipe::HASH_DOMAIN,
            Self::Value => hirsel_core_ir::static_data::VALUE_OBJECT_DOMAIN,
            Self::ForeignArchive => return None,
        })
    }

    pub fn hash(self, bytes: &[u8]) -> ContentHash {
        match self.domain() {
            Some(domain) => ContentHash::of_parts(domain, [bytes]),
            None => ContentHash(Sha256::digest(bytes).into()),
        }
    }

    pub(crate) fn hash_stream(
        self,
        length: u64,
        emit: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<ContentHash> {
        match self.domain() {
            Some(domain) => ContentHash::of_stream(domain, length, emit),
            None => {
                let mut hash = Sha256Writer::default();
                emit(&mut hash)?;
                Ok(ContentHash(hash.finish()))
            }
        }
    }
}

/// One object's bytes as a store holds them: a loose file, or a pack row
/// already checked.
pub struct Object {
    len: u64,
    source: Source,
    loose_key: Option<(u8, ContentHash)>,
}

enum Source {
    File(File),
    Packed(io::Cursor<Vec<u8>>),
}

impl Object {
    /// A regular file's object.
    pub(crate) fn file(file: File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "code object is not a regular file",
            ));
        }
        Ok(Self {
            len: metadata.len(),
            source: Source::File(file),
            loose_key: None,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }
}

impl Read for Object {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.source {
            Source::File(file) => {
                if !buf.is_empty()
                    && let Some((kind, hash)) = self.loose_key.take()
                {
                    crate::meter::trace::code_object(kind, hash);
                }
                file.read(buf)
            }
            Source::Packed(bytes) => bytes.read(buf),
        }
    }
}

#[derive(Clone)]
pub struct CodeStore {
    root: PathBuf,
    packs: Arc<Mutex<pack::Packs>>,
    /// The content store a cache store's packs are blobs of; `None` for a
    /// durable store.
    cache: Option<Store>,
    recipe_stage: Option<PathBuf>,
}

impl CodeStore {
    /// A durable store at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            packs: Arc::new(Mutex::new(pack::Packs::new(&root))),
            root,
            cache: None,
            recipe_stage: None,
        }
    }

    /// The cache store `name` in the content store at `cas`. A resident
    /// compiler is one process: its requests share the store's packs, so a
    /// row is checked once per process, as `pack` states.
    pub fn cache(cas: &Path, name: &str) -> io::Result<Self> {
        let root = cas.join(name);
        let store = Store::cas(cas)?;
        let packs = PACKS.get_or(Some(root.clone()), || {
            Ok::<_, io::Error>(Arc::new(Mutex::new(pack::Packs::cache(
                store.clone(),
                name,
            ))))
        })?;
        // Another process may have committed or merged since the last request.
        packs.lock().unwrap().relist();
        Ok(Self {
            cache: Some(store),
            packs,
            root,
            recipe_stage: None,
        })
    }

    pub fn for_request(
        command: &str,
        emit_recipe: bool,
        path: Option<PathBuf>,
        compiler: &Path,
    ) -> io::Result<Self> {
        let mut code = match path {
            Some(path) => Self::new(path),
            None if command == "build" => {
                Self::cache(&crate::store::collect::user()?, "code-store")?
            }
            None => Self::new(compiler.join("code-store")),
        };
        if emit_recipe {
            code.recipe_stage = std::env::var_os(PUBLISH_RECIPE_STAGE).map(PathBuf::from);
        }
        Ok(code)
    }

    /// Whether this is a build's own cache store.
    pub(crate) fn is_cache(&self) -> bool {
        self.cache.is_some()
    }

    /// A loose object's path.
    pub fn path(&self, kind: ObjectKind, hash: ContentHash) -> PathBuf {
        self.root
            .join(kind.directory())
            .join(crate::native::selection(hash))
    }

    /// The `kind` object named `hash`: a pack's whole row, else, in a durable
    /// store, the loose file. A damaged row is not found.
    pub fn open(&self, kind: ObjectKind, hash: ContentHash) -> io::Result<Object> {
        crate::meter::law_report::lookup(
            || -> io::Result<Object> {
                if let Some(bytes) = self.packs.lock().unwrap().read(kind, hash)? {
                    return Ok(Object {
                        len: bytes.len() as u64,
                        source: Source::Packed(io::Cursor::new(bytes)),
                        loose_key: None,
                    });
                }
                if self.cache.is_some() {
                    return Err(io::ErrorKind::NotFound.into());
                }
                let mut object = Object::file(
                    OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                        .open(self.path(kind, hash))?,
                )?;
                object.loose_key = Some((kind.code(), hash));
                Ok(object)
            },
            |result| match result {
                Ok(_) => Some(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Some(false),
                Err(_) => None,
            },
        )
    }

    /// Whether the store holds `object`: a whole pack row of its length, or,
    /// in a durable store, a loose file of its name.
    pub(crate) fn contains(&self, kind: ObjectKind, object: ObjectRef) -> io::Result<bool> {
        if self
            .packs
            .lock()
            .unwrap()
            .contains(kind, object.hash, object.len)?
        {
            return Ok(true);
        }
        if self.cache.is_some() {
            return Ok(false);
        }
        self.path(kind, object.hash).try_exists()
    }

    /// Write a cache store's pending objects as one pack. A durable store's
    /// objects are written by `put`.
    pub(crate) fn commit(&self) -> io::Result<()> {
        let _timing = crate::meter::law_report::span("store_write");
        self.packs.lock().unwrap().commit()
    }

    /// Make a private, already verified admission file durable and visible.
    pub(crate) fn publish_staged(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        staged: &Path,
    ) -> io::Result<()> {
        let path = self.path(kind, hash);
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let fence = File::open(parent)?;
        fence.lock_shared()?;
        let file = File::open(staged)?;
        file.set_permissions(Permissions::from_mode(0o400))?;
        file.sync_all()?;
        match fs::hard_link(staged, &path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                File::open(&path)?.set_modified(std::time::SystemTime::now())?;
            }
            Err(error) => return Err(error),
        }
        sync_dir(parent)?;
        sync_dir(&self.root)
    }

    /// Remove every object `keep` refuses that was not published within `fresh`; answer
    /// how many. `put` refreshes an object it finds present, so a publication's whole
    /// closure stays at least `fresh` after it was published, until an admission roots it.
    pub fn collect(
        &self,
        keep: impl Fn(ObjectKind, ContentHash) -> bool,
        fresh: std::time::Duration,
    ) -> io::Result<u64> {
        let floor = std::time::SystemTime::now()
            .checked_sub(fresh)
            .unwrap_or(std::time::UNIX_EPOCH);
        let mut removed = 0;
        for kind in [
            ObjectKind::Recipe,
            ObjectKind::Group,
            ObjectKind::Body,
            ObjectKind::Annex,
            ObjectKind::ForeignArchive,
            ObjectKind::Value,
        ] {
            let directory = self.root.join(kind.directory());
            let fence = match File::open(&directory) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            fence.lock()?;
            for row in fs::read_dir(&directory)? {
                let row = row?;
                if let Some(name) = row.file_name().to_str()
                    && let Ok(hash) = crate::native::recipe_build::parse_root(name)
                    && !keep(kind, hash)
                    && row.metadata()?.modified()? < floor
                {
                    fs::remove_file(row.path())?;
                    removed += 1;
                }
            }
            sync_dir(&directory)?;
        }
        Ok(removed)
    }

    /// Publish one checked object: a durable store's with an atomic,
    /// non-replacing name, a cache store's at its next commit.
    pub fn put(&self, kind: ObjectKind, bytes: &[u8]) -> io::Result<ObjectRef> {
        let hash = kind.hash(bytes);
        if kind == ObjectKind::Recipe
            && let Some(stage) = &self.recipe_stage
        {
            return Self::new(stage).put_addressed(kind, hash, bytes);
        }
        self.put_addressed(kind, hash, bytes)
    }

    /// `put` of an object whose name the caller computed.
    pub(crate) fn put_addressed(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &[u8],
    ) -> io::Result<ObjectRef> {
        self.put_addressed_with(kind, hash, bytes, || Arc::from(bytes))
    }

    /// Keep the producer's existing immutable bytes in a pending cache pack.
    pub(crate) fn put_shared(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &Arc<[u8]>,
    ) -> io::Result<ObjectRef> {
        self.put_addressed_with(kind, hash, bytes, || Arc::clone(bytes))
    }

    fn put_addressed_with(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &[u8],
        shared: impl FnOnce() -> Arc<[u8]>,
    ) -> io::Result<ObjectRef> {
        let object = ObjectRef {
            hash,
            len: bytes.len() as u64,
        };
        if self.cache.is_some() {
            if !self.contains(kind, object)? {
                self.packs.lock().unwrap().put(kind, object.hash, shared);
            }
            return Ok(object);
        }
        let path = self.path(kind, object.hash);
        let parent = path.parent().expect("objects have a kind directory");
        fs::create_dir_all(parent)?;
        // Collection checks age and unlinks under the exclusive side of this lock.
        let fence = File::open(parent)?;
        fence.lock_shared()?;
        if path.try_exists()? {
            // Published again: refresh it, so collection keeps it as long as a new object.
            File::open(&path)?.set_modified(std::time::SystemTime::now())?;
            return Ok(object);
        }
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(bytes)?;
        staged
            .as_file()
            .set_permissions(Permissions::from_mode(0o444))?;
        staged.as_file().sync_all()?;
        match staged.persist_noclobber(&path) {
            Ok(_) => {}
            Err(staged) if staged.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(staged) => return Err(staged.error),
        }
        sync_dir(parent)?;
        sync_dir(&self.root)?;
        Ok(object)
    }
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How a power loss may leave a renamed pack.
    #[derive(Clone, Copy, Debug)]
    enum Damage {
        /// Cut short at a record boundary.
        Cut(usize),
        /// Zero-filled from a record boundary to its end.
        Zeroed(usize),
        /// One payload's bytes zero-filled.
        Payload(usize),
    }

    /// A cache store's committed pack, damaged as a power loss may leave it
    /// at each record boundary and in each payload: every object reads back
    /// as the bytes put or is absent (`open` and `contains` agree), never
    /// other bytes; putting every object again and committing makes each
    /// one read back whole in a new process. The undamaged pack serves every
    /// object. Oracle: the bytes put.
    #[test]
    fn a_damaged_pack_is_a_miss_and_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let objects: Vec<(ObjectKind, Vec<u8>)> = vec![
            (ObjectKind::Body, b"body one".to_vec()),
            (ObjectKind::Body, vec![7; 5000]),
            (ObjectKind::Annex, b"annex".to_vec()),
            (ObjectKind::Group, (0..=255).collect()),
            (ObjectKind::Recipe, b"recipe".to_vec()),
            (ObjectKind::ForeignArchive, b"!<arch>\n".to_vec()),
        ];
        let put_all = |store: &CodeStore| {
            let refs = objects
                .iter()
                .map(|(kind, bytes)| store.put(*kind, bytes).unwrap())
                .collect::<Vec<_>>();
            store.commit().unwrap();
            refs
        };
        let written_root = dir.path().join("written");
        let written = CodeStore::cache(&written_root, "code").unwrap();
        let refs = put_all(&written);
        let files = |root: &Path| -> Vec<PathBuf> {
            let mut found = Vec::new();
            for shard in fs::read_dir(root).unwrap() {
                for file in fs::read_dir(shard.unwrap().path()).unwrap() {
                    found.push(file.unwrap().path());
                }
            }
            found
        };
        let [pack] = files(&written_root.join(crate::store::collect::BLOBS))
            .try_into()
            .unwrap();
        let bytes = fs::read(&pack).unwrap();
        let cuts = pack::tests::boundaries(&bytes);
        let payloads = refs
            .iter()
            .zip(&objects)
            .map(|(object, (_, content))| {
                let at = bytes
                    .windows(content.len())
                    .position(|w| w == content.as_slice())
                    .unwrap();
                assert_eq!(object.len, content.len() as u64);
                at..at + content.len()
            })
            .collect::<Vec<_>>();
        let damages = cuts
            .iter()
            .flat_map(|&cut| [Damage::Cut(cut), Damage::Zeroed(cut)])
            .chain((0..payloads.len()).map(Damage::Payload));
        for (case, damage) in damages.enumerate() {
            let mut damaged = bytes.clone();
            match damage {
                Damage::Cut(cut) => damaged.truncate(cut),
                Damage::Zeroed(cut) => damaged[cut..].fill(0),
                Damage::Payload(at) => damaged[payloads[at].clone()].fill(0),
            }
            let driver = dir.path().join(format!("case-{case}"));
            for file in files(&written_root.join(crate::store::collect::RECORDS))
                .into_iter()
                .chain([
                    pack.clone(),
                    written_root.join(crate::store::collect::LAYOUT),
                ])
            {
                let to = driver.join(file.strip_prefix(&written_root).unwrap());
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::copy(&file, &to).unwrap();
            }
            fs::write(
                driver.join(pack.strip_prefix(&written_root).unwrap()),
                &damaged,
            )
            .unwrap();
            let store = CodeStore::cache(&driver, "code").unwrap();
            let mut served = 0;
            for ((kind, content), object) in objects.iter().zip(&refs) {
                let held = store.contains(*kind, *object).unwrap();
                match store.open(*kind, object.hash) {
                    Ok(mut read) => {
                        let mut got = Vec::new();
                        read.read_to_end(&mut got).unwrap();
                        assert_eq!(&got, content, "{damage:?}: {kind:?} served other bytes");
                        assert!(held, "{damage:?}: {kind:?} read but not held");
                        served += 1;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        assert!(!held, "{damage:?}: {kind:?} held but not read");
                    }
                    Err(error) => panic!("{damage:?}: {kind:?}: {error}"),
                }
            }
            if damaged == bytes {
                assert_eq!(served, objects.len(), "{damage:?}: the whole pack");
            }
            assert_eq!(put_all(&store), refs);
            let rebuilt = CodeStore::cache(&driver, "code").unwrap();
            for ((kind, content), object) in objects.iter().zip(&refs) {
                let mut got = Vec::new();
                rebuilt
                    .open(*kind, object.hash)
                    .unwrap_or_else(|error| panic!("{damage:?}: {kind:?} after rebuild: {error}"))
                    .read_to_end(&mut got)
                    .unwrap();
                assert_eq!(&got, content, "{damage:?}: {kind:?} after rebuild");
            }
        }
    }
}
