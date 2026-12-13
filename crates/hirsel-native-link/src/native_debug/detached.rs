use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hex;
use hirsel_core_layout::ObjectFormat;
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};

const IMAGE_NOTE: &str = ".note.hirsel.image-digest";
const UUID_NOTE: &str = ".note.hirsel.image-uuid";
const OWNER: &[u8] = b"Hirsel\0";

pub enum ImageDigest {
    Assembly,
    Detached,
}

impl ImageDigest {
    pub fn hash(self, image: &[u8]) -> ContentHash {
        let mut sha = self.start(image.len());
        sha.update(image);
        ContentHash(sha.finalize().into())
    }

    /// The detached and assembly digests, in that order. Feed each chunk to
    /// both SHA-256 states while the chunk is still in cache.
    pub fn hash_pair(image: &[u8]) -> (ContentHash, ContentHash) {
        let mut detached = Self::Detached.start(image.len());
        let mut assembly = Self::Assembly.start(image.len());
        for chunk in image.chunks(16 * 1024) {
            detached.update(chunk);
            assembly.update(chunk);
        }
        (
            ContentHash(detached.finalize().into()),
            ContentHash(assembly.finalize().into()),
        )
    }

    fn start(self, len: usize) -> Sha256 {
        let mut sha = Sha256::new();
        if matches!(self, Self::Detached) {
            // Match the existing ContentHash::of_bytes framing. Assembly
            // records and the launcher's image files use raw SHA-256.
            let domain = b"hirsel.text.v1";
            sha.update((domain.len() as u64).to_le_bytes());
            sha.update(domain);
            sha.update((len as u64).to_le_bytes());
        }
        sha
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_image_hashes_match_their_wire_domains() {
        for len in [0, 1, 55, 56, 63, 64, 65, 16_383, 16_384, 16_385, 98_317] {
            let image: Vec<_> = (0..len).map(|i| (i % 251) as u8).collect();
            let (detached, assembly) = ImageDigest::hash_pair(&image);
            assert_eq!(
                detached,
                ContentHash::of_parts("hirsel.text.v1", [image.as_slice()])
            );
            assert_eq!(assembly, ContentHash(Sha256::digest(&image).into()));
        }
    }
}

pub enum Identity<'a> {
    BuildId(&'a [u8]),
    Uuid([u8; 16]),
    ImageDigest(ContentHash),
}

pub fn format(format: object::BinaryFormat) -> io::Result<ObjectFormat> {
    match format {
        object::BinaryFormat::Elf => Ok(ObjectFormat::Elf),
        object::BinaryFormat::MachO => Ok(ObjectFormat::MachO),
        other => Err(io::Error::other(format!(
            "no native image format {other:?}"
        ))),
    }
}

fn build_id_path(bytes: &[u8]) -> PathBuf {
    let id = hex::encode(bytes);
    Path::new(".build-id")
        .join(&id[..2])
        .join(format!("{}.debug", &id[2..]))
}

impl<'a> Identity<'a> {
    pub fn of(file: &object::File<'a>, image: &[u8]) -> io::Result<Self> {
        let recorded = match format(file.format())? {
            ObjectFormat::Elf => file
                .build_id()
                .map_err(io::Error::other)?
                .filter(|id| !id.is_empty())
                .map(Self::BuildId),
            ObjectFormat::MachO => file.mach_uuid().map_err(io::Error::other)?.map(Self::Uuid),
        };
        Ok(recorded.unwrap_or_else(|| Self::ImageDigest(ImageDigest::Detached.hash(image))))
    }

    pub fn path(&self, image: &Path) -> PathBuf {
        match self {
            Self::BuildId(bytes) => image.with_file_name(build_id_path(bytes)),
            Self::Uuid(_) => super::dsym::path(image),
            Self::ImageDigest(hash) => {
                image.with_file_name(Path::new(".hirsel-debug").join(format!("{hash}.debug")))
            }
        }
    }

    pub(super) fn write_note(&self, object: &mut object::write::Object<'_>) {
        match self {
            Self::BuildId(id) => note(
                object,
                ".note.gnu.build-id",
                b"GNU\0",
                object::elf::NT_GNU_BUILD_ID.0,
                id,
            ),
            Self::Uuid(uuid) => note(object, UUID_NOTE, OWNER, 3, uuid),
            Self::ImageDigest(hash) => note(object, IMAGE_NOTE, OWNER, 1, &hash.0),
        }
    }

    pub fn recorded(debug: &object::File<'a>) -> io::Result<Option<Self>> {
        if let Some(id) = debug.build_id().map_err(io::Error::other)?
            && !id.is_empty()
        {
            return Ok(Some(Self::BuildId(id)));
        }
        let header = note_bytes(OWNER, 1, &[]).len();
        if let Some(section) = debug.section_by_name(UUID_NOTE) {
            let data = section.data().map_err(io::Error::other)?;
            return Ok(data
                .get(header..header + 16)
                .map(|uuid| Self::Uuid(uuid.try_into().unwrap())));
        }
        let Some(section) = debug.section_by_name(IMAGE_NOTE) else {
            return Ok(None);
        };
        let data = section.data().map_err(io::Error::other)?;
        Ok(data
            .get(header..header + 32)
            .map(|hash| Self::ImageDigest(ContentHash(hash.try_into().unwrap()))))
    }

    fn matches(&self, file: &object::File<'_>) -> bool {
        match self {
            Self::BuildId(id) => file.build_id().is_ok_and(|actual| actual == Some(*id)),
            Self::Uuid(uuid) => file.mach_uuid().is_ok_and(|actual| actual == Some(*uuid)),
            Self::ImageDigest(hash) => file
                .section_by_name(IMAGE_NOTE)
                .and_then(|section| section.data().ok())
                .is_some_and(|data| data == note_bytes(OWNER, 1, &hash.0)),
        }
    }
}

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

fn note(object: &mut object::write::Object<'_>, name: &str, owner: &[u8], kind: u32, bytes: &[u8]) {
    let section = object.add_section(vec![], name.as_bytes().to_vec(), object::SectionKind::Note);
    object.append_section_data(section, &note_bytes(owner, kind, bytes), 4);
}

pub enum SymbolSource {
    EmbeddedDwarf,
    DetachedDwarf(Vec<u8>),
    SymtabOnly,
    OffsetsOnly,
}

impl SymbolSource {
    pub fn tier(&self) -> &'static str {
        match self {
            Self::EmbeddedDwarf | Self::DetachedDwarf(_) => "full_dwarf",
            Self::SymtabOnly => "symtab_only",
            Self::OffsetsOnly => "offsets_only",
        }
    }
}

fn has_dwarf(file: &object::File<'_>) -> bool {
    [".debug_info", ".debug_line"].into_iter().all(|name| {
        file.section_by_name(name)
            .is_some_and(|section| section.size() != 0)
    })
}

/// A release build bundle carries the linker's DWARF as its own section.
/// Seek past the checked program and its sources, which a native PC cannot use.
fn read_symbols(path: &Path) -> io::Result<Vec<u8>> {
    use hirsel_core_ir::debug_bundle::{self, MAGIC, NATIVE_DWARF};
    use io::{BufRead as _, Read as _, Seek as _};
    let mut file = io::BufReader::new(std::fs::File::open(path)?);
    let mut bytes = Vec::new();
    if file.fill_buf()?.starts_with(MAGIC) {
        let length = file.get_ref().metadata()?.len();
        let table = debug_bundle::section_table(&mut file, length).map_err(io::Error::other)?;
        let (_, range) = table
            .into_iter()
            .find(|(name, _)| name == NATIVE_DWARF)
            .ok_or_else(|| io::Error::other("debug bundle contains no linked native DWARF"))?;
        file.seek(io::SeekFrom::Start(range.start))?;
        let len = range.end - range.start;
        if file.take(len).read_to_end(&mut bytes)? as u64 != len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    } else {
        file.read_to_end(&mut bytes)?;
    }
    Ok(bytes)
}

/// Resolve standard ELF DWARF by GNU build ID or the exact image digest.
/// `image` is the sampled mapping's ELF file, even if its path has been replaced.
/// A supplied `debug_path` names a detached file, bundle, or directory of matching files.
pub fn resolve_symbols(
    image_path: &Path,
    image: &[u8],
    debug_path: Option<&Path>,
) -> io::Result<SymbolSource> {
    let file = object::File::parse(image).map_err(io::Error::other)?;
    let embedded = has_dwarf(&file);
    if embedded && file.symbol_table().is_some() {
        return Ok(SymbolSource::EmbeddedDwarf);
    }
    let identity = Identity::of(&file, image)?;
    let candidates = if let Some(path) = debug_path {
        if path.is_dir() {
            match identity {
                Identity::BuildId(id) => vec![
                    path.join(build_id_path(id)),
                    path.join(format!("{}.debug", hex::encode(id))),
                ],
                Identity::ImageDigest(hash) => vec![path.join(format!("{hash}.debug"))],
                Identity::Uuid(_) => image_path
                    .file_name()
                    .map(|name| path.join("Contents/Resources/DWARF").join(name))
                    .into_iter()
                    .collect(),
            }
        } else {
            vec![path.to_owned()]
        }
    } else {
        let mut paths = vec![identity.path(image_path)];
        if let Identity::BuildId(id) = identity {
            paths.push(Path::new("/usr/lib/debug").join(build_id_path(id)));
        }
        paths
    };
    for path in candidates {
        let bytes = match read_symbols(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if let Ok(debug) = object::File::parse(bytes.as_slice())
            && file.architecture() == debug.architecture()
            && identity.matches(&debug)
            && has_dwarf(&debug)
        {
            return Ok(SymbolSource::DetachedDwarf(bytes));
        }
    }
    Ok(if embedded {
        SymbolSource::EmbeddedDwarf
    } else if file
        .symbols()
        .any(|symbol| symbol.kind() == object::SymbolKind::Text && symbol.is_definition())
    {
        SymbolSource::SymtabOnly
    } else {
        SymbolSource::OffsetsOnly
    })
}
