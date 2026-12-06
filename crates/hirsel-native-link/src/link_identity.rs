use hirsel_core_ids::ContentHash;
use std::io;

/// An executable file's link identity: its linker build ID, else its bytes.
/// It names the file a resident compiler serves from, not its products.
pub fn read(reader: &mut (impl io::Read + io::Seek)) -> io::Result<ContentHash> {
    use object::Object as _;
    let linked = {
        let cache = object::read::ReadCache::new(&mut *reader);
        object::File::parse(&cache).ok().and_then(|binary| {
            binary
                .build_id()
                .ok()
                .flatten()
                .filter(|id| !id.is_empty())
                .map(|id| ContentHash::of_parts("hirsel.compiler-link-id.v1", [id]))
        })
    };
    if let Some(identity) = linked {
        return Ok(identity);
    }
    // Linkers/formats without a build ID retain the complete executable
    // identity, `ContentHash::of_bytes` of the file, hashed as it streams.
    let length = reader.seek(io::SeekFrom::End(0))?;
    reader.rewind()?;
    ContentHash::of_stream("hirsel.text.v1", length, |hash| {
        io::copy(reader, hash).map(drop)
    })
}
