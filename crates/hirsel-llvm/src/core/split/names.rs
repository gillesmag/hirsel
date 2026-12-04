use super::{Header, LE, ObjectFormat, elf, error, format, macho, raw};
use object::read::elf::{FileHeader as _, SectionHeader as _, Sym as _};

/// Non-local names defined or referenced by an object, in symbol table order.
/// The object retains all binding and visibility information for the linker.
#[derive(Default)]
pub struct NativeNames {
    pub defined: Vec<Vec<u8>>,
    pub referenced: Vec<Vec<u8>>,
}

pub fn native_names(object: &[u8]) -> Result<NativeNames, String> {
    match format(object)? {
        ObjectFormat::Elf => elf_names(object, true),
        ObjectFormat::MachO => macho::native_names(object),
    }
}

pub(super) fn elf_names(object: &[u8], definitions: bool) -> Result<NativeNames, String> {
    let header = Header::parse(object).map_err(error)?;
    let table = header.sections(LE, object).map_err(error)?;
    let symbols = table.symbols(LE, object, elf::SHT_SYMTAB).map_err(error)?;
    let mut names = NativeNames::default();
    for symbol in symbols.iter() {
        if symbol.st_bind().0 == raw::STB_LOCAL || symbol.st_name(LE) == 0 {
            continue;
        }
        let output = if symbol.is_undefined(LE) {
            &mut names.referenced
        } else if definitions {
            &mut names.defined
        } else {
            continue;
        };
        output.push(symbols.symbol_name(LE, symbol).map_err(error)?.to_vec());
    }
    Ok(names)
}
