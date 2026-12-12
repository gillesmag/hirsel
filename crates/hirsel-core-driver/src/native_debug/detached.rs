use cranelift_object::object as emitted_object;
use hirsel_core_ids::ContentHash;
use hirsel_native_link::native_debug::{Identity, dsym};
use std::{fs::File, io, path::Path, sync::Arc};

const REVISION_NOTE: &str = ".note.hirsel.revision";
const OWNER: &[u8] = b"Hirsel\0";

fn note_bytes(owner: &[u8], kind: u32, bytes: &[u8]) -> Vec<u8> {
    let mut note = Vec::new();
    note.extend_from_slice(&(owner.len() as u32).to_le_bytes());
    note.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    note.extend_from_slice(&kind.to_le_bytes());
    note.extend_from_slice(owner);
    note.resize(note.len().next_multiple_of(4), 0);
    note.extend_from_slice(bytes);
    note.resize(note.len().next_multiple_of(4), 0);
    note
}

/// Record the 32-byte code revision in a non-allocatable ELF note on test,
/// recording, replay, and Place links so stripped `--release` executables
/// remain inspectable without `.symtab`.
pub(crate) fn add_revision_note(
    object: &mut emitted_object::write::Object<'_>,
    revision: &[u8; 32],
) {
    match object.format() {
        emitted_object::BinaryFormat::Elf => {
            let section = object.add_section(
                vec![],
                REVISION_NOTE.as_bytes().to_vec(),
                emitted_object::SectionKind::Note,
            );
            object.append_section_data(section, &note_bytes(OWNER, 4, revision), 4);
        }
        emitted_object::BinaryFormat::MachO => {}
        _ => unreachable!("Hirsel writes ELF and Mach-O objects"),
    }
}

// Equal code can bind to different source coordinates. Include the binding
// identity in the linker build ID even when only the side product holds DWARF.
pub(crate) fn add_source_note(object: &mut emitted_object::write::Object<'_>, source: ContentHash) {
    match object.format() {
        emitted_object::BinaryFormat::Elf => {
            let section = object.add_section(
                vec![],
                b".note.hirsel.source".to_vec(),
                emitted_object::SectionKind::Note,
            );
            object.append_section_data(section, &note_bytes(OWNER, 2, &source.0), 4);
        }
        // Mach-O has no notes; ld64's LC_UUID digests the image, so the
        // identity is image bytes ld64 must keep without a reference.
        emitted_object::BinaryFormat::MachO => {
            let section = object.add_section(
                b"__TEXT".to_vec(),
                b"__hirsel_source".to_vec(),
                emitted_object::SectionKind::ReadOnlyData,
            );
            object.section_mut(section).flags = emitted_object::SectionFlags::MachO {
                flags: emitted_object::macho::S_REGULAR
                    | emitted_object::macho::S_ATTR_NO_DEAD_STRIP,
            };
            let offset = object.append_section_data(section, &source.0, 1);
            // The resident linker locates changed input bytes by a symbol in
            // the linked image. The source digest changes even on a text edit.
            object.add_symbol(emitted_object::write::Symbol {
                name: b"hirsel_source_identity".to_vec(),
                value: offset,
                size: source.0.len() as u64,
                kind: emitted_object::SymbolKind::Data,
                scope: emitted_object::SymbolScope::Compilation,
                weak: false,
                section: emitted_object::write::SymbolSection::Section(section),
                flags: emitted_object::SymbolFlags::None,
            });
        }
        _ => unreachable!("Hirsel writes ELF and Mach-O objects"),
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn read_revision_note(file: &object::File<'_>) -> Option<[u8; 32]> {
    use object::{Object as _, ObjectSection as _};
    let header = note_bytes(OWNER, 4, &[]).len();
    let data = file.section_by_name(REVISION_NOTE)?.data().ok()?;
    data.get(header..header + 32)?.try_into().ok()
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn assert_stripped_release_elf(executable: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    use object::Object as _;
    let image = object::File::parse(bytes).unwrap();
    match hirsel_native_link::native_debug::object_format(image.format()).unwrap() {
        hirsel_core_layout::ObjectFormat::Elf => {
            assert!(
                image.section_by_name(".symtab").is_none(),
                "release ELF must strip .symtab"
            );
            let hirsel_native_link::native_debug::SymbolSource::DetachedDwarf(rows) =
                hirsel_native_link::native_debug::resolve_symbols(executable, bytes, None).unwrap()
            else {
                panic!("missing detached DWARF for stripped release ELF");
            };
            assert!(
                !hirsel_native_link::native_debug::source_positions(&rows)
                    .unwrap()
                    .is_empty(),
                "detached DWARF must retain source positions bound via ELF debug aliases"
            );
            Some(rows)
        }
        hirsel_core_layout::ObjectFormat::MachO => None,
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn assert_rl1_image_symbols(
    bytes: &[u8],
    release: bool,
    recording_on: bool,
    use_recipe: bool,
    tag: &str,
    record_only_symbol: fn(&str) -> bool,
) {
    use object::{Object as _, ObjectSymbol as _};
    let image = object::File::parse(bytes).unwrap();
    let is_elf = match hirsel_native_link::native_debug::object_format(image.format()).unwrap() {
        hirsel_core_layout::ObjectFormat::Elf => true,
        hirsel_core_layout::ObjectFormat::MachO => false,
    };
    if release && is_elf {
        assert!(
            image.section_by_name(".symtab").is_none(),
            "release ELF must strip .symtab: {tag}"
        );
        return;
    }
    let definitions = || {
        image
            .symbols()
            .filter(|symbol| symbol.is_definition())
            .filter_map(|symbol| symbol.name().ok())
            .map(|name| {
                if is_elf {
                    name
                } else {
                    name.strip_prefix('_').unwrap_or(name)
                }
            })
    };
    let defines_recording_entry = definitions().any(|name| name == "hirsel_core_os_run_recording");
    assert_eq!(
        defines_recording_entry, recording_on,
        "RL1 recording entry: {tag}, recipe={use_recipe}"
    );
    if !recording_on {
        let leaked: Vec<_> = definitions().filter(|n| record_only_symbol(n)).collect();
        assert!(
            leaked.is_empty(),
            "RL1 no recording runtime symbols: {tag}: {leaked:?}"
        );
    }
}

/// Write the bundle at `target` for `image` from `debug`, the
/// detached debug object whose `.debug_*` sections it carries.
fn write_dsym(target: &Path, image: &[u8], debug: &[u8]) -> io::Result<()> {
    let bytes = dsym(image, debug)?;
    let dwarf = target.parent().unwrap();
    let contents = dwarf.parent().and_then(Path::parent).unwrap();
    std::fs::create_dir_all(dwarf)?;
    let identifier = target.file_name().unwrap_or_default().to_string_lossy();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>CFBundleDevelopmentRegion</key>\n\t<string>English</string>\n\
         \t<key>CFBundleIdentifier</key>\n\t<string>com.apple.xcode.dsym.{identifier}</string>\n\
         \t<key>CFBundleInfoDictionaryVersion</key>\n\t<string>6.0</string>\n\
         \t<key>CFBundlePackageType</key>\n\t<string>dSYM</string>\n\
         \t<key>CFBundleSignature</key>\n\t<string>????</string>\n\
         \t<key>CFBundleShortVersionString</key>\n\t<string>1.0</string>\n\
         \t<key>CFBundleVersion</key>\n\t<string>1</string>\n\
         </dict>\n</plist>\n"
    );
    for (path, bytes) in [
        (contents.join("Info.plist"), plist.as_bytes()),
        (target.to_owned(), &bytes[..]),
    ] {
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        crate::store::write_bounded(&mut staged, &[bytes])?;
        let (_, staged) = staged.into_parts();
        crate::executable::publish_output(&staged, &path)?;
        staged.keep()?;
    }
    Ok(())
}

fn deliver(
    path: &Path,
    image: &[u8],
    debug: &[u8],
    source: Option<&File>,
) -> io::Result<std::path::PathBuf> {
    // The debug object records the image's identity; hashing the image again
    // would only find it.
    let recorded = object::File::parse(debug).map_err(io::Error::other)?;
    let identity = match Identity::recorded(&recorded)? {
        Some(identity) => identity,
        None => Identity::of(
            &object::File::parse(image).map_err(io::Error::other)?,
            image,
        )?,
    };
    // The debug companion is staged first. Report a blocked executable
    // directory before attempting to create its debug subdirectories.
    crate::executable::output_directory(path)?;
    let target = identity.path(path);
    if let Identity::Uuid(_) = identity {
        write_dsym(&target, image, debug)?;
        return Ok(target);
    }
    let parent = target.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    crate::executable::fill(staged.as_file_mut(), debug, source)?;
    let (_, staged) = staged.into_parts();
    crate::executable::publish_output(&staged, &target)?;
    staged.keep()?;
    Ok(target)
}

/// A linked executable's bytes: built in memory, or the file the linker or a
/// link slot wrote, mapped read-only so the image is never also a heap copy
/// counted against `RLIMIT_DATA` (crate::read_only_map).
#[derive(Clone)]
pub(crate) enum ImageBytes {
    /// Shared with the resident incremental link, which patches it next time.
    Built(Arc<Vec<u8>>),
    Mapped(Arc<crate::read_only_map::ReadOnlyMap>),
}

impl ImageBytes {
    /// The finished file `path`, mapped.
    pub(crate) fn map(path: &Path) -> io::Result<Self> {
        Self::map_file(&File::open(path)?)
    }

    pub(crate) fn map_file(file: &File) -> io::Result<Self> {
        Ok(Self::Mapped(Arc::new(
            crate::read_only_map::ReadOnlyMap::open(file)?,
        )))
    }
}

impl std::ops::Deref for ImageBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Built(bytes) => bytes,
            Self::Mapped(map) => map.bytes(),
        }
    }
}

impl From<Arc<Vec<u8>>> for ImageBytes {
    fn from(bytes: Arc<Vec<u8>>) -> Self {
        Self::Built(bytes)
    }
}

impl From<Vec<u8>> for ImageBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Built(Arc::new(bytes))
    }
}

/// A linked executable and its detached debug file.
///
/// Neither ever enters the content store. A build or run keeps its image in a
/// link slot ([`slots`]) for the next request of the same link key; a test
/// links into its session's scratch directory and keeps nothing.
pub(crate) struct NativeImage {
    pub(crate) private_variants: usize,
    pub(crate) bytes: ImageBytes,
    pub(crate) debug: Vec<u8>,
    /// Raw SHA-256 computed with the detached digest on a fresh ELF assembly.
    pub(crate) assembly_digest: Option<ContentHash>,
    /// The slot files the checked bytes were read from or written to, which
    /// delivery reflinks: whatever later evicts the slot, these descriptors
    /// hold those bytes. None for an image no slot holds.
    blobs: Option<[File; 2]>,
}

/// The link slots: at most [`slots::CAPACITY`] linked images, outside the
/// content store, the most recently used kept.
///
/// A slot is the directory `links/<link key>` beside the store's `keys/` and
/// `o/`, holding `record` (the private variant count and each file's
/// xxh3-64), `image` and `debug`. Its name is the key its bytes are a function
/// of, so each write publishes a complete temporary
/// directory. A relink replaces a damaged slot as a whole. A read checks both files against
/// the record: a damaged, short or missing file is a miss, and the build links
/// again. A hit or a write sets the slot's modification time; after a write,
/// every slot past the newest [`slots::CAPACITY`] is removed. The collector
/// never walks `links/`. Nothing is synced (`crate::store`).
pub(crate) mod slots {
    use super::NativeImage;
    use crate::store::Store;
    use hirsel_core_ids::ContentHash;
    use std::fs::{self, File};
    use std::io::{self, Read as _};
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// How many linked images a store keeps.
    pub(crate) const CAPACITY: usize = 8;
    const RECORD: &str = "record";
    const IMAGE: &str = "image";
    const DEBUG: &str = "debug";
    #[cfg(test)]
    thread_local! {
        pub(in crate::native_debug) static STEP: std::cell::Cell<Option<fn(&str, &Path)>> =
            const { std::cell::Cell::new(None) };
    }

    #[cfg(test)]
    fn step(name: &str, staged: &Path) {
        if let Some(run) = STEP.get() {
            run(name, staged);
        }
    }

    /// The link slots of the content store at `cas`.
    pub fn root(cas: &Path) -> PathBuf {
        cas.join(crate::store::collect::LINKS)
    }

    fn slot(cas: &Path, key: ContentHash) -> PathBuf {
        root(cas).join(key.to_string())
    }

    fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn touch(path: &Path) {
        if let Ok(directory) = File::open(path) {
            let _ = directory.set_modified(SystemTime::now());
        }
    }

    /// The file at `path`, read by `read`, when its bytes check against `check`.
    fn checked<T: std::ops::Deref<Target = [u8]>>(
        path: &Path,
        check: u64,
        read: impl FnOnce(&mut File) -> io::Result<T>,
    ) -> io::Result<Option<(T, File)>> {
        let Some(mut file) = present(File::open(path))? else {
            return Ok(None);
        };
        let bytes = read(&mut file)?;
        Ok((crate::store::checksum(&bytes) == check).then_some((bytes, file)))
    }

    /// The image kept under `key` beside the store at `cas`, when its slot
    /// checks whole.
    pub(crate) fn load(cas: &Path, key: ContentHash) -> io::Result<Option<NativeImage>> {
        let _phase = crate::meter::trace::span("link slot probe");
        let path = slot(cas, key);
        let Some((private_variants, image, debug)) = present(fs::read(path.join(RECORD)))?
            .and_then(|bytes| crate::decode::<(usize, u64, u64)>(&bytes))
        else {
            return Ok(None);
        };
        let Some((bytes, image)) = checked(&path.join(IMAGE), image, |file| {
            super::ImageBytes::map_file(file)
        })?
        else {
            return Ok(None);
        };
        let Some((debug, detached)) = checked(&path.join(DEBUG), debug, |file| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        })?
        else {
            return Ok(None);
        };
        touch(&path);
        Ok(Some(NativeImage {
            bytes,
            debug,
            private_variants,
            assembly_digest: None,
            blobs: Some([image, detached]),
        }))
    }

    /// Keep `image` under `key` beside the store at `cas`, then remove every
    /// slot past the newest [`CAPACITY`]. Without a store (a test's image),
    /// keep nothing.
    pub(crate) fn keep(
        store: Option<&Store>,
        key: ContentHash,
        image: &mut NativeImage,
    ) -> io::Result<()> {
        let Some(store) = store else {
            return Ok(());
        };
        let _phase = crate::meter::trace::span("link slot write");
        let links = root(store.root());
        fs::create_dir_all(&links)?;
        let staged = store.scratch()?;
        let replacement = staged.path().join("new");
        fs::create_dir(&replacement)?;
        let record = (
            image.private_variants,
            crate::store::checksum(&image.bytes),
            crate::store::checksum(&image.debug),
        );
        for (name, bytes) in [
            (RECORD, &crate::encode(&record)?[..]),
            (IMAGE, &image.bytes[..]),
            (DEBUG, &image.debug[..]),
        ] {
            let mut file = File::create(replacement.join(name))?;
            crate::store::write_bounded(&mut file, &[bytes])?;
            #[cfg(test)]
            step(name, staged.path());
        }
        let blobs = [
            File::open(replacement.join(IMAGE))?,
            File::open(replacement.join(DEBUG))?,
        ];
        // Reserve room before publishing so a killed writer cannot leave
        // more than CAPACITY slots. Only the namespace changes are serialized.
        let directory = File::open(&links)?;
        directory.lock()?;
        let target = links.join(key.to_string());
        retire(&target, &staged.path().join("old"))?;
        #[cfg(test)]
        step("retired", staged.path());
        evict(&links, staged.path())?;
        #[expect(
            clippy::disallowed_methods,
            reason = "link slot: the reader checks the recorded checksums, so a torn slot is a miss"
        )]
        fs::rename(&replacement, &target)?;
        #[cfg(test)]
        step("published", staged.path());
        touch(&target);
        image.blobs = Some(blobs);
        Ok(())
    }

    /// Make room for one slot. Move the oldest names into locked scratch;
    /// readers with open files keep their snapshot and deletion is off-lock.
    fn evict(links: &Path, staged: &Path) -> io::Result<()> {
        let mut kept = Vec::new();
        for entry in fs::read_dir(links)? {
            let entry = entry?;
            kept.push((entry.metadata()?.modified()?, entry));
        }
        if kept.len() < CAPACITY {
            return Ok(());
        }
        kept.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, entry) in kept.drain(CAPACITY - 1..) {
            retire(&entry.path(), &staged.join(entry.file_name()))?;
            #[cfg(test)]
            step("evicted", staged);
        }
        Ok(())
    }

    fn retire(slot: &Path, aside: &Path) -> io::Result<()> {
        #[expect(
            clippy::disallowed_methods,
            reason = "retires a cache name before deleting it; publishes nothing a reader trusts after a crash"
        )]
        present(fs::rename(slot, aside)).map(|_| ())
    }
}

impl NativeImage {
    pub(crate) fn new(bytes: ImageBytes, debug: Vec<u8>, private_variants: usize) -> Self {
        Self {
            bytes,
            debug,
            private_variants,
            assembly_digest: None,
            blobs: None,
        }
    }

    pub fn deliver(&self, path: &Path) -> io::Result<Option<std::path::PathBuf>> {
        let _phase = crate::meter::trace::span("output delivery");
        let [image, detached] = match &self.blobs {
            Some([image, detached]) => [Some(image), Some(detached)],
            None => [None, None],
        };
        // A slab script (crate::slab) has no debug file.
        let debug = (!self.debug.is_empty())
            .then(|| deliver(path, &self.bytes, &self.debug, detached))
            .transpose()?;
        crate::executable::deliver(path, &self.bytes, image)?;
        Ok(debug)
    }
}

/// If the detached debug object identifies the image by exact byte digest
/// (no GNU build ID), update its `.note.hirsel.image-digest` payload in place
/// to match `stripped`.
pub(crate) fn retarget_digest(
    debug: &mut [u8],
    stripped: &[u8],
    assembling: bool,
) -> Result<Option<ContentHash>, crate::native::NativeStop> {
    use crate::native::NativeStop;
    use hirsel_native_link::native_debug::ImageDigest;
    use object::{Object as _, ObjectSection as _};

    const IMAGE_NOTE: &str = ".note.hirsel.image-digest";
    const HEADER_LEN: usize = 20; // 12-byte Nhdr + b"Hirsel\0" padded to 4 bytes

    let range = {
        let parsed = object::File::parse(&*debug)
            .map_err(|error| NativeStop::Link(format!("parse detached debug: {error}")))?;
        let Some(section) = parsed.section_by_name(IMAGE_NOTE) else {
            return Ok(None);
        };
        let Some((offset, size)) = section.file_range() else {
            return Ok(None);
        };
        let start = usize::try_from(offset)
            .ok()
            .and_then(|o| o.checked_add(HEADER_LEN))
            .ok_or_else(|| NativeStop::Link("detached image-digest note offset overflow".into()))?;
        let end = start
            .checked_add(32)
            .ok_or_else(|| NativeStop::Link("detached image-digest note end overflow".into()))?;
        if usize::try_from(size)
            .ok()
            .is_none_or(|s| s < HEADER_LEN + 32)
            || end > debug.len()
        {
            return Err(NativeStop::Link(
                "detached image-digest note is truncated".into(),
            ));
        }
        start..end
    };
    let (digest, assembly) = if assembling {
        let (detached, assembly) = ImageDigest::hash_pair(stripped);
        (detached, Some(assembly))
    } else {
        (ImageDigest::Detached.hash(stripped), None)
    };
    debug[range].copy_from_slice(&digest.0);
    Ok(assembly)
}
