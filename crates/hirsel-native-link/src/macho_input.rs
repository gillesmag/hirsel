//! Mach-O commands, sections and external symbols of a link input.
use object::macho::{
    LC_SEGMENT_64, LC_SYMTAB, MH_MAGIC_64, N_ABS, N_EXT, N_INDR, N_PBUD, N_SECT, N_STAB, N_TYPE,
    N_UNDF, SECTION_TYPE,
};

fn le<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    le(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    le(bytes, at).map(u64::from_le_bytes)
}

fn fixed_name(bytes: &[u8]) -> &[u8] {
    bytes.split(|byte| *byte == 0).next().unwrap_or(bytes)
}

/// A 64-bit little-endian Mach-O file: its header and load commands.
pub struct MachO<'a> {
    bytes: &'a [u8],
    commands: &'a [u8],
    count: u32,
}

pub struct MachSection<'a> {
    pub segment: &'a [u8],
    pub name: &'a [u8],
    pub flags: u32,
    offset: u32,
    size: u64,
}

pub struct MachSymbol<'a> {
    pub name: &'a [u8],
    pub kind: u8,
    pub section: u8,
    pub desc: u16,
    value: u64,
}

impl MachSymbol<'_> {
    pub fn debug(&self) -> bool {
        self.kind & N_STAB != 0
    }

    /// An external definition: in a section, absolute, indirect, or common
    /// (undefined with a size).
    pub fn defines(&self) -> bool {
        !self.debug()
            && self.kind & N_EXT.0 != 0
            && match object::macho::SymbolType(self.kind & N_TYPE) {
                N_SECT | N_ABS | N_INDR => true,
                N_UNDF => self.value != 0,
                _ => false,
            }
    }

    pub fn imports(&self) -> bool {
        !self.debug()
            && match object::macho::SymbolType(self.kind & N_TYPE) {
                N_UNDF => self.kind & N_EXT.0 != 0 && self.value == 0,
                N_PBUD => true,
                _ => false,
            }
    }
}

impl<'a> MachO<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if u32_at(bytes, 0)? != MH_MAGIC_64 {
            return None;
        }
        let size = usize::try_from(u32_at(bytes, 20)?).ok()?;
        Some(Self {
            bytes,
            commands: bytes.get(32..32usize.checked_add(size)?)?,
            count: u32_at(bytes, 16)?,
        })
    }

    pub fn header(&self, at: usize) -> u32 {
        u32_at(self.bytes, at).unwrap_or(0)
    }

    /// Each load command's type and bytes, or `None` for a malformed table.
    pub fn commands(&self) -> Option<Vec<(u32, &'a [u8])>> {
        let mut at = 0usize;
        let mut commands = Vec::new();
        for _ in 0..self.count {
            let kind = u32_at(self.commands, at)?;
            let size = usize::try_from(u32_at(self.commands, at + 4)?).ok()?;
            if size < 8 || size % 8 != 0 {
                return None;
            }
            commands.push((kind, self.commands.get(at..at.checked_add(size)?)?));
            at += size;
        }
        Some(commands)
    }

    /// Every section of every `LC_SEGMENT_64`, in order: `n_sect` counts from one.
    pub fn sections(&self) -> Option<Vec<MachSection<'a>>> {
        let mut sections = Vec::new();
        for (kind, command) in self.commands()? {
            if kind != LC_SEGMENT_64.0 {
                continue;
            }
            let count = usize::try_from(u32_at(command, 64)?).ok()?;
            for index in 0..count {
                let at = 72usize.checked_add(index.checked_mul(80)?)?;
                let row = command.get(at..at.checked_add(80)?)?;
                sections.push(MachSection {
                    name: fixed_name(&row[..16]),
                    segment: fixed_name(&row[16..32]),
                    size: u64_at(row, 40)?,
                    offset: u32_at(row, 48)?,
                    flags: u32_at(row, 64)?,
                });
            }
        }
        Some(sections)
    }

    /// The symbol table's entries, or `None` for a malformed or repeated `LC_SYMTAB`.
    pub fn symbols(&self) -> Option<impl Iterator<Item = Option<MachSymbol<'a>>>> {
        let mut tables = self
            .commands()?
            .into_iter()
            .filter(|(kind, _)| *kind == LC_SYMTAB.0);
        let (table, strings) = match (tables.next(), tables.next()) {
            (None, _) => (&[][..], &[][..]),
            (Some((_, command)), None) => {
                let span = |offset: usize, len: usize| {
                    let start = usize::try_from(u32_at(command, offset)?).ok()?;
                    let len = usize::try_from(u32_at(command, len)?).ok()?;
                    self.bytes.get(start..start.checked_add(len)?)
                };
                let count = usize::try_from(u32_at(command, 12)?).ok()?;
                let start = usize::try_from(u32_at(command, 8)?).ok()?;
                let table = self
                    .bytes
                    .get(start..start.checked_add(count.checked_mul(16)?)?)?;
                (table, span(16, 20)?)
            }
            (Some(_), Some(_)) => return None,
        };
        Some(table.chunks_exact(16).map(move |row| {
            let name = strings.get(usize::try_from(u32_at(row, 0)?).ok()?..)?;
            Some(MachSymbol {
                name: fixed_name(name),
                kind: row[4],
                section: row[5],
                desc: u16::from_le_bytes([row[6], row[7]]),
                value: u64_at(row, 8)?,
            })
        }))
    }
}

impl<'a> MachSection<'a> {
    pub fn kind(&self) -> u32 {
        self.flags & SECTION_TYPE
    }

    pub fn content(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        let start = usize::try_from(self.offset).ok()?;
        bytes.get(start..start.checked_add(usize::try_from(self.size).ok()?)?)
    }
}

/// Call `defined` with each symbol a Mach-O link input defines, or `None`
/// when `bytes` is not a well-formed Mach-O file.
pub(crate) fn definitions<E>(
    bytes: &[u8],
    defined: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Option<Result<(), E>> {
    let file = MachO::parse(bytes)?;
    for symbol in file.symbols()? {
        let symbol = symbol?;
        if symbol.defines() {
            if let Err(error) = defined(symbol.name) {
                return Some(Err(error));
            }
        }
    }
    Some(Ok(()))
}
