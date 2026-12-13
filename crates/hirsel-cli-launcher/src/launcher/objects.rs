use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::sha256::Sha256Writer;
use hirsel_durable_publish::{durable_publish, sync_dir};
use std::collections::BTreeSet;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub enum AssembledArtifact<'a> {
    Executable(&'a [u8]),
    Packed(&'a [u8]),
}

pub struct Records {
    root: PathBuf,
    _owner: Option<File>,
}

impl Records {
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("LOCK"))?;
        owner.try_lock()?;
        for name in ["images", "assemblies", "modules", "descriptions"] {
            let dir = root.join(name);
            fs::create_dir_all(&dir)?;
            sync_dir(&dir)?;
        }
        sync_dir(&root)?;
        Ok(Self {
            root,
            _owner: Some(owner),
        })
    }

    pub fn read_only(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
            _owner: None,
        })
    }

    pub fn put_assembly(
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

    pub fn assembly(&self, identity: ContentHash) -> io::Result<AssemblyRecord> {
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
    pub fn image_path(&self, digest: ContentHash) -> PathBuf {
        self.key("images", digest)
    }

    pub fn module_path(&self, assembly: ContentHash) -> PathBuf {
        self.key("modules", assembly)
    }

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

    pub fn read_module_description(module: &Path, n_place: u64) -> Option<hirsel_sdk::Describe> {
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

    pub(crate) fn open_module_named(
        &self,
        assembly: ContentHash,
        digest: ContentHash,
    ) -> io::Result<PathBuf> {
        let path = self.module_path(assembly);
        let file = File::open(&path)?;
        let (_, actual) = hirsel_mod::named(&file)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "module digest"))?;
        if actual != digest {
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

    pub fn collect(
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

#[cfg(test)]
thread_local! {
    static WRITE_RECORD_SYNC_DIR_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn write_record(path: &Path, bytes: &[u8], mode: u32, immutable: bool) -> io::Result<()> {
    let parent = path.parent().unwrap();
    if immutable && record_matches(path, bytes)? {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    let (_, staged) = file.into_parts();
    #[cfg(test)]
    WRITE_RECORD_SYNC_DIR_CALLS.with(|calls| calls.set(calls.get() + 1));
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

#[cfg(test)]
pub(super) fn take_write_record_sync_dir_calls() -> usize {
    WRITE_RECORD_SYNC_DIR_CALLS.with(|calls| calls.replace(0))
}

#[cfg(test)]
pub(super) fn encode_test_describe(digest: [u8; 32], n_place: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let push_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_le_bytes());
    let push_u64 = |buf: &mut Vec<u8>, v: u64| buf.extend_from_slice(&v.to_le_bytes());
    let push_bytes = |buf: &mut Vec<u8>, b: &[u8]| {
        push_u32(buf, b.len() as u32);
        buf.extend_from_slice(b);
    };
    push_u32(&mut out, u32::MAX);
    push_u32(&mut out, hirsel_core_ids::launch::DESCRIBE_VERSION);
    push_bytes(&mut out, &digest);
    push_bytes(&mut out, b"x86_64-unknown-linux-gnu");
    push_u64(&mut out, n_place);
    push_bytes(&mut out, &[0u8; 32]);
    for _ in 0..6 {
        push_u32(&mut out, 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn immutable_write_record_skips_redundant_sync_dir_and_recovers_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record");
        let payload = b"immutable-record-payload";

        let _ = take_write_record_sync_dir_calls();
        write_record(&path, payload, 0o400, true).unwrap();
        assert_eq!(
            take_write_record_sync_dir_calls(),
            1,
            "initial write must durably publish and sync parent dir"
        );
        let first_ino = fs::metadata(&path).unwrap().ino();

        write_record(&path, payload, 0o400, true).unwrap();
        assert_eq!(
            take_write_record_sync_dir_calls(),
            0,
            "already-matching immutable record must not call sync_dir"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().ino(),
            first_ino,
            "already-matching immutable record must not rewrite the file"
        );

        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, b"tampered-record-payload!").unwrap();
        write_record(&path, payload, 0o400, true).unwrap();
        assert_eq!(
            take_write_record_sync_dir_calls(),
            1,
            "tampered record replacement must durably publish and sync parent dir"
        );
        assert_eq!(fs::read(&path).unwrap(), payload);
        assert_ne!(
            fs::metadata(&path).unwrap().ino(),
            first_ino,
            "tampered record must be replaced atomically"
        );
    }

    #[test]
    fn put_description_skips_redundant_sync_dir_and_refuses_invalid_binding() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::open(dir.path()).unwrap();
        let recipe = hirsel_core_ir::release_recipe::ObjectRef {
            hash: ContentHash([0x11; 32]),
            len: 0,
        };
        let mod_bytes = b"packed-module-bytes";
        let record =
            AssemblyRecord::new_packed(recipe, ContentHash([0x22; 32]), 1 << 20, mod_bytes);
        records
            .put_assembly(&record, AssembledArtifact::Packed(mod_bytes))
            .unwrap();

        let describe = encode_test_describe(record.digest.0, 1 << 16);
        let _ = take_write_record_sync_dir_calls();
        records.put_description(&record, &describe).unwrap();

        let _ = take_write_record_sync_dir_calls();
        records.put_description(&record, &describe).unwrap();
        assert_eq!(
            take_write_record_sync_dir_calls(),
            0,
            "repeat put_description must not call sync_dir"
        );

        let mut wrong_digest = record.digest.0;
        wrong_digest[0] ^= 1;
        let bad = encode_test_describe(wrong_digest, 1 << 16);
        let err = records.put_description(&record, &bad).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn open_module_named_checks_header_and_table_and_open_module_catches_payload_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::open(dir.path()).unwrap();
        let recipe = hirsel_core_ir::release_recipe::ObjectRef {
            hash: ContentHash([0x33; 32]),
            len: 0,
        };
        let mod_bytes = hirsel_mod::Image {
            header: hirsel_mod::Header {
                target: hirsel_core_layout::Target::X86_64Linux,
                backend: hirsel_mod::Backend::Cranelift,
                policy: 0,
                abi: hirsel_mod::abi(),
                compiler: ContentHash([0x44; 32]),
                coreir: recipe.hash,
                text_align: 64,
                data_align: 64,
                density: hirsel_mod::Density::Packed,
            },
            text: vec![0x90; 64],
            data: vec![0; 8],
            imports: Vec::new(),
            text_fixups: Vec::new(),
            data_fixups: Vec::new(),
            entries: Vec::new(),
            spans: Vec::new(),
            cfi: Vec::new(),
            sites: Vec::new(),
            names: Vec::new(),
        }
        .encode();
        let record =
            AssemblyRecord::new_packed(recipe, ContentHash([0x55; 32]), 1 << 20, &mod_bytes);
        records
            .put_assembly(&record, AssembledArtifact::Packed(&mod_bytes))
            .unwrap();

        let path = records
            .open_module_named(record.identity, record.digest)
            .unwrap();
        assert_eq!(path, records.module_path(record.identity));

        let mut wrong = record.digest;
        wrong.0[0] ^= 1;
        assert_eq!(
            records
                .open_module_named(record.identity, wrong)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, &mod_bytes[..mod_bytes.len() - 1]).unwrap();
        assert_eq!(
            records
                .open_module_named(record.identity, record.digest)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let mut payload_tampered = mod_bytes.clone();
        *payload_tampered.last_mut().unwrap() ^= 0x01;
        fs::write(&path, &payload_tampered).unwrap();
        assert_eq!(
            records
                .open_module(record.identity, record.digest)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
