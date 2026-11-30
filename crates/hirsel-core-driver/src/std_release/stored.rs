//! How a release std side is kept in its store: its record, its parts'
//! bitcode and objects by part index, and its lent bodies by content. A
//! prebuilt side's objects and every side's lent bodies are each one
//! Zstandard frame that records its content size.
use super::*;

/// The level a release std's frames are written at. Reads cost about the
/// same at every level; higher ones shrink a prebuilt std by a few percent
/// for minutes more to publish it.
const LEVEL: i32 = 9;

/// One Zstandard frame of `bytes`.
fn compress(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(zstd_safe::compress_bound(bytes.len()));
    zstd_safe::compress(&mut frame, bytes, LEVEL)
        .map_err(|code| io::Error::other(zstd_safe::get_error_name(code)))?;
    Ok(frame)
}

/// The bytes one frame [`compress`] wrote holds, at the size it records.
fn decompress(frame: &[u8]) -> io::Result<Vec<u8>> {
    let size = zstd_safe::get_frame_content_size(frame)
        .ok()
        .flatten()
        .and_then(|size| usize::try_from(size).ok())
        .ok_or_else(|| io::Error::other("a release std frame records no size"))?;
    let mut bytes = Vec::with_capacity(size);
    zstd_safe::decompress(&mut bytes, frame)
        .map_err(|code| io::Error::other(zstd_safe::get_error_name(code)))?;
    if bytes.len() != size {
        return Err(io::Error::other(
            "a release std frame is not its recorded size",
        ));
    }
    Ok(bytes)
}

/// A side's lent bodies, as the frame [`StdSide::lent_bytes`] reads.
pub(super) fn put_lent(store: &Store, lent: &[u8]) -> io::Result<Bare> {
    store.put_blob(&compress(lent)?)
}

pub(super) fn write_compressed(store: &Store, key: ContentHash, bytes: &[u8]) -> io::Result<()> {
    store.put_keyed_blob(key, &compress(bytes)?).map(drop)
}

fn read_compressed(store: &Store, key: ContentHash) -> io::Result<Option<(Bare, Vec<u8>)>> {
    let Some((blob, frame)) = store.get_keyed_blob(key)? else {
        return Ok(None);
    };
    Ok(Some((blob, decompress(&frame)?)))
}

/// A linker input only for a prebuilt part the program actually reaches,
/// named by its compressed blob and checked as the bytes it links.
pub(super) fn read_prebuilt_object(
    store: &Store,
    key: ContentHash,
) -> io::Result<Option<(Bare, NativeObject)>> {
    let Some((blob, payload)) = read_compressed(store, key)? else {
        return Ok(None);
    };
    let native: NativeObject =
        decode(&payload).ok_or_else(|| io::Error::other("invalid prebuilt release std object"))?;
    let check = crate::store::checksum(&native.bytes);
    Ok(Some((Bare { check, ..blob }, native)))
}

/// The record stored under `key` when it decodes, is of `kin` and its own
/// content derives `key`, with every part assigned to a module. Anything
/// else is a miss.
pub(super) fn load_record(
    store: &Store,
    key: ContentHash,
    kin: ContentHash,
) -> io::Result<Option<StdRecord>> {
    let Some(record) = store
        .get(key)?
        .and_then(|bytes| decode::<StdRecord>(&bytes))
    else {
        return Ok(None);
    };
    let sound = record.schema == STD_SCHEMA
        && !record.parts.is_empty()
        && record
            .parts
            .iter()
            .all(|part| part.module < record.exports.len())
        && side_key(kin, record.prebuilt, &record.requested, &record.units)? == key;
    Ok(sound.then_some(record))
}

/// Whether the side under `key` still holds what a link of it may read:
/// its lent bodies and every part's bitcode, from which a part whose object
/// is missing is generated. A side missing any is a miss and is lowered
/// again, so a cache that lost a file never fails a build (2834). A prebuilt
/// side ships in its image, where nothing collects it, and is taken whole.
/// A blob present but damaged is still a stop when it is read.
pub(super) fn whole(store: &Store, key: ContentHash, record: &StdRecord) -> io::Result<bool> {
    if record.prebuilt {
        return Ok(true);
    }
    if !store.has_blob(record.lent.address)? {
        return Ok(false);
    }
    for i in 0..record.parts.len() {
        if !store.has_keyed_blob(code_name(key, i)?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn part_name(key: ContentHash, i: usize) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-part.v1", &(key, i as u64))
}

pub(super) fn code_name(key: ContentHash, i: usize) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-code.v1", &(key, i as u64))
}

/// Where `std-product` publishes its image's prebuilt release std, inside
/// the image's store.
pub(crate) const PREBUILT: &str = "release-std";

/// The name the key of the side prebuilt for `kin` is stored under.
pub(super) fn prebuilt_name(kin: ContentHash) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-prebuilt.v1", &kin)
}

/// A side's key: its kin's, its roots', and its own units' content.
pub(super) fn side_key(
    kin: ContentHash,
    prebuilt: bool,
    roots: &[Identity],
    units: &[(Identity, ContentHash)],
) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-side.v3", &(kin, prebuilt, roots, units))
}

impl StdSide {
    pub(crate) fn lent_key(&self) -> Option<ContentHash> {
        self.lent.map(|blob| blob.address)
    }

    /// The inliner reads the original bitcode. The store verifies the frame
    /// against the same record that supplies its content address to cache keys.
    pub(crate) fn lent_bytes(&self) -> Result<Vec<u8>, NativeStop> {
        let Some(blob) = self.lent else {
            return Ok(Vec::new());
        };
        let frame = self
            .parts
            .store
            .as_ref()
            .expect("a std side with lent bodies has a store")
            .get_blob(blob)?
            .ok_or_else(|| NativeStop::Entry("the release std's lent bodies are missing".into()))?;
        Ok(decompress(&frame)?)
    }
}
