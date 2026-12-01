//! Publication of native images and resident reuse of source positions.
use std::path::Path;
pub mod bundle;
pub(crate) mod detached;
pub(crate) mod positions;
#[cfg(test)]
mod tests;

pub fn symbol_source(
    path: &Path,
    image: &[u8],
    debug_path: Option<&Path>,
) -> std::io::Result<hirsel_prof::SymbolSource> {
    use hirsel_native_link::native_debug::SymbolSource as Resolved;
    use hirsel_prof::SymbolSource;
    let symbols = hirsel_native_link::native_debug::resolve_symbols(path, image, debug_path)?;
    Ok(match symbols {
        Resolved::EmbeddedDwarf => SymbolSource::EmbeddedDwarf,
        Resolved::DetachedDwarf(bytes) => SymbolSource::DetachedDwarf(bytes),
        Resolved::SymtabOnly => SymbolSource::SymtabOnly,
        Resolved::OffsetsOnly => SymbolSource::OffsetsOnly,
    })
}
