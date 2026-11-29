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
    // Linkers/formats without a build ID retain the complete executable identity.
    reader.rewind()?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(ContentHash::of_bytes(&bytes))
}
