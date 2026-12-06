//! The launcher's retained objects (launch.md "Recording and replay"): each assembled
//! dedicated executable under `images/` by its SHA-256, each assembled packed Place module
//! under `modules/` by its assembly identity, and each assembly record under `assemblies/`
//! by its identity. A writer holds `LOCK`; a reader opened with `read_only` relies on its
//! caller to exclude writers.
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::ContentHash;
use hirsel_host_tools::{durable_publish, sync_dir};
use hirsel_pkg::package_content::Sha256Writer;
use std::collections::BTreeSet;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(crate) enum AssembledArtifact<'a> {
    Executable(&'a [u8]),
    Packed(&'a [u8]),
}

pub(crate) struct Records {
    root: PathBuf,
    _owner: Option<File>,
}

impl Records {
    pub(crate) fn open(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("LOCK"))?;
        owner.try_lock()?;
        for name in ["images", "assemblies", "modules", "descriptions"] {
            fs::create_dir_all(root.join(name))?;
        }
        sync_dir(&root)?;
        Ok(Self {
            root,
            _owner: Some(owner),
        })
    }

    pub(crate) fn read_only(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
            _owner: None,
        })
    }

    /// Write the assembled artifact (executable image OR packed Place module), then the
    /// assembly record: a record that can be read always has the artifact it names.
    pub(crate) fn put_assembly(
        &self,
        record: &AssemblyRecord,
        artifact: AssembledArtifact<'_>,
    ) -> io::Result<()> {
        match artifact {
            AssembledArtifact::Executable(bytes) => {
                debug_assert!(!record.packed);
                write_record(&self.image_path(record.digest), bytes, 0o500, true)?;
            }
            AssembledArtifact::Packed(module) => {
                debug_assert!(record.packed);
                write_record(&self.module_path(record.identity), module, 0o400, true)?;
            }
        }
        let payload = record.encode();
        write_record(
            &self.key("assemblies", record.identity),
            &payload,
            0o400,
            true,
        )
    }

    /// Find an existing retained assembly record matching `(recipe, toolchain, link_closure,
    /// recording, packed)` whose on-disk artifact exists and passes digest verification.
    /// This is a cache: a record that cannot be read, including one refused by
    /// [`read_assembly`] for its length, is a miss and the caller assembles again.
    /// Readers that need a named record ([`Self::assembly`], [`Self::for_image`],
    /// collection) refuse it instead.
    pub(crate) fn find_cached(
        &self,
        recipe: ContentHash,
        toolchain: ContentHash,
        link_closure: ContentHash,
        recording: bool,
        packed: bool,
    ) -> io::Result<Option<AssemblyRecord>> {
        let dir = self.root.join("assemblies");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".tmp") {
                continue;
            }
            let Some(key) = name
                .to_str()
                .and_then(|s| hirsel_core_driver::native::recipe_build::parse_root(s).ok())
            else {
                continue;
            };
            let Ok(record) = self.assembly(key) else {
                continue;
            };
            if record.recipe != recipe
                || record.toolchain != toolchain
                || record.link_closure != link_closure
                || record.recording != recording
                || record.packed != packed
            {
                continue;
            }
            let valid = if packed {
                self.open_module(record.identity, record.digest).is_ok()
            } else {
                self.open_image(record.digest).is_ok()
            };
            if valid {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    pub(crate) fn assembly(&self, identity: ContentHash) -> io::Result<AssemblyRecord> {
        read_assembly(&self.key("assemblies", identity), identity)
    }

    pub(crate) fn for_image(&self, digest: ContentHash) -> io::Result<AssemblyRecord> {
        let mut found = None;
        for entry in fs::read_dir(self.root.join("assemblies"))? {
            let name = entry?.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|s| hirsel_core_driver::native::recipe_build::parse_root(s).ok())
            else {
                continue;
            };
            let record = self.assembly(key)?;
            if record.digest == digest && found.replace(record).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ambiguous retained image, select an assembly",
                ));
            }
        }
        found.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no retained assembly for restored release",
            )
        })
    }
    pub(crate) fn image_path(&self, digest: ContentHash) -> PathBuf {
        self.key("images", digest)
    }

    pub(crate) fn module_path(&self, assembly: ContentHash) -> PathBuf {
        self.key("modules", assembly)
    }

    /// Runner supplies the full Describe for the artifact and allowance it opened.
    pub(crate) fn put_description(&self, record: &AssemblyRecord, bytes: &[u8]) -> io::Result<()> {
        let description = hirsel_sdk::Describe::read(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        if !record.packed
            || description.digest != record.digest.0
            || bytes.len() as u64 > description.n_place
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Packed Describe binding",
            ));
        }
        write_record(
            &self.key("descriptions", record.identity),
            bytes,
            0o400,
            true,
        )
    }

    pub(crate) fn read_module_description(
        module: &Path,
        n_place: u64,
    ) -> Option<hirsel_sdk::Describe> {
        let abs = std::path::absolute(module).ok()?;
        let module_dir = abs
            .parent()
            .filter(|dir| dir.ends_with("objects/modules"))?;
        let objects = Self::read_only(module_dir.parent()?).ok()?;
        let assembly =
            hirsel_core_driver::native::recipe_build::parse_root(abs.file_name()?.to_str()?)
                .ok()?;
        let record = objects.assembly(assembly).ok()?;
        if !record.packed {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(objects.key("descriptions", assembly))
            .ok()?
            .take(n_place.saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > n_place {
            return None;
        }
        let description = hirsel_sdk::Describe::read(&bytes).ok()?;
        if description.n_place != n_place || description.digest != record.digest.0 {
            return None;
        }
        let module = fs::read(&abs).ok()?;
        (hirsel_mod::digest(&module) == record.digest).then_some(description)
    }

    /// Read and verify the Place module of a packed assembly against its recorded digest.
    pub(crate) fn open_module(
        &self,
        assembly: ContentHash,
        digest: ContentHash,
    ) -> io::Result<PathBuf> {
        let path = self.module_path(assembly);
        let bytes = fs::read(&path)?;
        if hirsel_mod::digest(&bytes) != digest {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "module digest"));
        }
        Ok(path)
    }

    pub(crate) fn open_image(&self, digest: ContentHash) -> io::Result<File> {
        let mut file = File::open(self.image_path(digest))?;
        let mut hash = Sha256Writer::default();
        io::copy(&mut file, &mut hash)?;
        if hash.finish() != digest.0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "image digest"));
        }
        Ok(file)
    }

    pub(crate) fn collect(
        &self,
        assemblies: &BTreeSet<ContentHash>,
        images: &BTreeSet<ContentHash>,
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64> {
        let mut removed = 0;
        for (name, keep) in [
            ("assemblies", assemblies),
            ("modules", assemblies),
            ("descriptions", assemblies),
            ("images", images),
        ] {
            let dir = self.root.join(name);
            for row in fs::read_dir(&dir)? {
                checkpoint();
                let row = row?;
                if row.file_name().as_encoded_bytes().starts_with(b".tmp") {
                    fs::remove_file(row.path())?;
                    continue;
                }
                if let Some(name) = row.file_name().to_str()
                    && let Ok(hash) = hirsel_core_driver::native::recipe_build::parse_root(name)
                    && !keep.contains(&hash)
                {
                    fs::remove_file(row.path())?;
                    removed += 1;
                }
            }
            sync_dir(&dir)?;
        }
        Ok(removed)
    }

    fn key(&self, directory: &str, hash: ContentHash) -> PathBuf {
        self.root.join(directory).join(hash.to_string())
    }
}

/// Read the assembly record at `path` named `identity`. A file of any other length,
/// such as a short or older record, is refused by name.
pub(crate) fn read_assembly(path: &Path, identity: ContentHash) -> io::Result<AssemblyRecord> {
    let mut bytes = Vec::with_capacity(AssemblyRecord::LEN + 1);
    File::open(path)?
        .take(AssemblyRecord::LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    let bytes = <&[u8; AssemblyRecord::LEN]>::try_from(bytes.as_slice())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "assembly record length"))?;
    AssemblyRecord::decode(identity, bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "assembly record key or mode"))
}

fn write_record(path: &Path, bytes: &[u8], mode: u32, immutable: bool) -> io::Result<()> {
    let parent = path.parent().unwrap();
    if immutable && record_matches(path, bytes)? {
        return sync_dir(parent);
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    let (_, staged) = file.into_parts();
    durable_publish(&staged, path)?;
    staged.keep()?;
    Ok(())
}

fn record_matches(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let mut existing = match File::open(path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if existing.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0; 8192];
    for wanted in bytes.chunks(buffer.len()) {
        let chunk = &mut buffer[..wanted.len()];
        existing.read_exact(chunk)?;
        if chunk != wanted {
            return Ok(false);
        }
    }
    Ok(existing.read(&mut buffer[..1])? == 0)
}
