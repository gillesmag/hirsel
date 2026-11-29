//! Native debug objects, detached identities and source positions.
mod detached;
mod dsym;
mod elf;
mod macho;
#[cfg(any(test, feature = "test-dwarf"))]
mod positions;
mod side;

pub use detached::{
    Identity, ImageDigest, SymbolSource, add_source_note, format as object_format, resolve_symbols,
};
pub use dsym::file as dsym;
pub use macho::{executable_uuid, macho_structure};
#[cfg(any(test, feature = "test-dwarf"))]
pub use positions::source_positions;
pub use side::{Located, ProductLocations, bind, bind_linked};
