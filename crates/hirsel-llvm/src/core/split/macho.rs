//! The Mach-O forms of the symbol queries and the std rename, read from the
//! object's bytes by <mach-o/loader.h> and <mach-o/nlist.h>, as the rename
//! writes them. Names are the compiler's: the leading `_` is taken off on read
//! and put back on write.
use super::{NativeNames, error};

const NLIST: usize = 16;
pub(super) const LC_SYMTAB: u32 = 0x2;
const N_STAB: u8 = 0xe0;
const N_EXT: u8 = 0x01;
const N_TYPE: u8 = 0x0e;
const N_UNDF: u8 = 0x0;
const N_SECT: u8 = 0xe;
const N_WEAK_DEF: u16 = 0x0080;

fn word(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "truncated Mach-O object".to_owned())
}

fn unmangled(name: &[u8]) -> &[u8] {
    name.strip_prefix(b"_").unwrap_or(name)
}

/// One load command: its kind, its file offset and its `cmdsize` bytes,
/// header included.
pub(super) struct Command<'a> {
    pub(super) cmd: u32,
    pub(super) at: usize,
    pub(super) bytes: &'a [u8],
}

/// The load commands of a 64-bit little-endian Mach-O object, in order. Each
/// is at least a command header long and lies, with all `ncmds` of them,
/// inside `sizeofcmds` and the object: whatever reads a command's fields
/// reads its own bytes.
pub(super) fn commands(object: &[u8]) -> Result<Vec<Command<'_>>, String> {
    use object::read::macho::MachHeader as _;
    let header =
        object::macho::MachHeader64::<object::LittleEndian>::parse(object, 0).map_err(error)?;
    let mut commands = header
        .load_commands(object::LittleEndian, object, 0)
        .map_err(error)?;
    let mut out = Vec::new();
    while let Some(command) = commands.next().map_err(error)? {
        out.push(Command {
            cmd: command.cmd().0,
            at: usize::try_from(command.offset()).map_err(error)?,
            bytes: command.raw_data(),
        });
    }
    Ok(out)
}

/// An LC_SYMTAB command with its symbol and string tables, each inside the
/// object: `symbols` is exactly `nsyms` nlist_64 entries.
pub(super) struct Symtab<'a> {
    /// The command's file offset.
    pub(super) command: usize,
    pub(super) symoff: usize,
    pub(super) symbols: &'a [u8],
    pub(super) stroff: usize,
    pub(super) strings: &'a [u8],
}

impl<'a> Symtab<'a> {
    pub(super) fn read(object: &'a [u8], command: &Command<'a>) -> Result<Self, String> {
        let field = |at| word(command.bytes, at).map(|v| v as usize);
        let (symoff, nsyms, stroff, strsize) = (field(8)?, field(12)?, field(16)?, field(20)?);
        let symbols = nsyms
            .checked_mul(NLIST)
            .and_then(|len| object.get(symoff..symoff.checked_add(len)?))
            .ok_or("truncated Mach-O symbol table")?;
        let strings = stroff
            .checked_add(strsize)
            .and_then(|end| object.get(stroff..end))
            .ok_or("truncated Mach-O string table")?;
        Ok(Symtab {
            command: command.at,
            symoff,
            symbols,
            stroff,
            strings,
        })
    }

    /// The object's symbol table, if it has one.
    fn of(object: &'a [u8]) -> Result<Option<Self>, String> {
        commands(object)?
            .iter()
            .find(|c| c.cmd == LC_SYMTAB)
            .map(|c| Self::read(object, c))
            .transpose()
    }
}

/// One nlist_64: its offset, name, n_type and n_desc.
struct Symbol<'a> {
    entry: usize,
    name: &'a [u8],
    kind: u8,
    desc: u16,
}

fn symbols<'a>(table: &Symtab<'a>) -> Result<Vec<Symbol<'a>>, String> {
    table
        .symbols
        .as_chunks::<NLIST>()
        .0
        .iter()
        .enumerate()
        .map(|(index, raw)| {
            let entry = table.symoff + index * NLIST;
            let rest = table
                .strings
                .get(word(raw, 0)? as usize..)
                .ok_or("Mach-O symbol name out of range")?;
            let end = rest
                .iter()
                .position(|&b| b == 0)
                .ok_or("unterminated Mach-O symbol name")?;
            Ok(Symbol {
                entry,
                name: &rest[..end],
                kind: raw[4],
                desc: u16::from_le_bytes([raw[6], raw[7]]),
            })
        })
        .collect()
}

fn names(object: &[u8], keep: impl Fn(&Symbol<'_>) -> bool) -> Result<Vec<Vec<u8>>, String> {
    let Some(table) = Symtab::of(object)? else {
        return Ok(Vec::new());
    };
    Ok(symbols(&table)?
        .iter()
        .filter(|symbol| external(symbol) && keep(symbol))
        .map(|symbol| unmangled(symbol.name).to_vec())
        .collect())
}

fn external(symbol: &Symbol<'_>) -> bool {
    !symbol.name.is_empty() && symbol.kind & N_STAB == 0 && symbol.kind & N_EXT != 0
}

/// External definitions in a section that are not weak.
pub(super) fn strong_definitions(object: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    names(object, |s| {
        s.kind & N_TYPE == N_SECT && s.desc & N_WEAK_DEF == 0
    })
}

/// External names the object does not define.
pub(super) fn undefined_symbols(object: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    names(object, |s| s.kind & N_TYPE == N_UNDF)
}

pub(super) fn native_names(object: &[u8]) -> Result<NativeNames, String> {
    let mut names = NativeNames::default();
    if let Some(table) = Symtab::of(object)? {
        for symbol in symbols(&table)?.iter().filter(|s| external(s)) {
            let output = if symbol.kind & N_TYPE == N_UNDF {
                &mut names.referenced
            } else {
                &mut names.defined
            };
            output.push(unmangled(symbol.name).to_vec());
        }
    }
    Ok(names)
}

/// Renames symbols by appending their new names to the string table, which
/// an object file ends with, and pointing each symbol at its own.
pub(super) fn rename(
    object: &[u8],
    rename: &dyn Fn(&[u8]) -> Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let Some(table) = Symtab::of(object)? else {
        return Ok(object.to_vec());
    };
    let (command, strsize) = (table.command, table.strings.len());
    if table.stroff + strsize != object.len() {
        return Err("Mach-O string table is not at the end of the object".into());
    }
    let mut out = object.to_vec();
    let mut strings = Vec::new();
    for symbol in symbols(&table)? {
        if symbol.name.is_empty() {
            continue;
        }
        if let Some(new) = rename(unmangled(symbol.name)) {
            let offset = u32::try_from(strsize + strings.len()).map_err(error)?;
            if symbol.name.starts_with(b"_") {
                strings.push(b'_');
            }
            strings.extend_from_slice(&new);
            strings.push(0);
            out[symbol.entry..symbol.entry + 4].copy_from_slice(&offset.to_le_bytes());
        }
    }
    strings.resize(strings.len().next_multiple_of(8), 0);
    let size = u32::try_from(strsize + strings.len()).map_err(error)?;
    out.extend_from_slice(&strings);
    out[command + 20..command + 24].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}
