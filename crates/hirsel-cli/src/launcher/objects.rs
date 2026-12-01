//! The launcher's retained objects (launch.md "Recording and replay"): each assembled image
//! under `images/` by its SHA-256, and each assembly record under `assemblies/` by its
//! identity. An assembly the launcher serves packed also has its Place module under
//! `modules/`, by the same identity. A writer holds `LOCK`; a reader opened with `read_only` relies on its caller to
//! exclude writers.
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_content::Sha256Writer;
use std::collections::BTreeSet;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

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
        for name in ["images", "assemblies", "modules"] {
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

    /// Write the image, then the Place module of a packed assembly, then the record:
    /// a record that can be read has everything it names.
    pub(crate) fn put_assembly(
        &self,
        record: &AssemblyRecord,
        bytes: &[u8],
        module: Option<&[u8]>,
    ) -> io::Result<()> {
        write_record(&self.image_path(record.digest), bytes, 0o500, true)?;
        if let Some(module) = module {
            write_record(&self.module_path(record.identity), module, 0o400, true)?;
        }
        let payload = record.encode();
        write_record(
            &self.key("assemblies", record.identity),
            &payload,
            0o400,
            true,
        )
    }

    pub(crate) fn assembly(&self, identity: ContentHash) -> io::Result<AssemblyRecord> {
        let mut file = File::open(self.key("assemblies", identity))?;
        let mut bytes = [0; 129];
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "assembly record length",
            ));
        }
        AssemblyRecord::decode(identity, &bytes).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "assembly record key or mode")
        })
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

    fn module_path(&self, assembly: ContentHash) -> PathBuf {
        self.key("modules", assembly)
    }

    /// The Place module of an assembly served packed. An assembly without one runs in
    /// a dedicated process.
    pub(crate) fn module(&self, assembly: ContentHash) -> io::Result<Option<PathBuf>> {
        let path = self.module_path(assembly);
        Ok(path.try_exists()?.then_some(path))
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
    ) -> io::Result<u64> {
        let mut removed = 0;
        for (name, keep) in [
            ("assemblies", assemblies),
            ("modules", assemblies),
            ("images", images),
        ] {
            let dir = self.root.join(name);
            for row in fs::read_dir(&dir)? {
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

fn write_record(path: &Path, bytes: &[u8], mode: u32, immutable: bool) -> io::Result<()> {
    let parent = path.parent().unwrap();
    if !immutable || !path.try_exists()? {
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(bytes)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        file.as_file().sync_all()?;
        if immutable {
            match file.persist_noclobber(path) {
                Ok(_) => (),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.error),
            }
        } else {
            file.persist(path)?;
        }
    }
    sync_dir(parent)
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}
