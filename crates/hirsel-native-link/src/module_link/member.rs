//! Immutable linker input. Only the compiler that emits a changed member reads
//! its object file. The next layout resolves its neighbors from these symbol and section rows.
use super::*;
use std::ops::Range;
use std::sync::OnceLock;

/// A decoded object member borrowing its section payloads directly from `raw`
/// without per-section `Box<[u8]>` copies.
pub struct LinkMember {
    pub(super) header: MemberHeader,
}

/// Compact object metadata retained across Pass 1 and Pass 2 of a streaming
/// link without keeping raw section payload bytes resident in memory.
pub(super) struct MemberHeader {
    pub(super) format: ObjectFormat,
    pub(super) arch: object::Architecture,
    // A loaded member already pins its immutable object, including its string
    // table. Only streaming headers need a separate copy of the names.
    backing: Arc<dyn AsRef<[u8]> + Send + Sync>,
    symbols: Box<[Symbol]>,
    sections: Box<[Section]>,
    /// Dense map from object section index to position in `sections`, or `u32::MAX`.
    section_map: Box<[u32]>,
    /// What names the member's cells: the global names it defines, or its bytes
    /// when it defines none. Member order never reaches it.
    pub(super) key: ContentHash,
    /// The digest of the member's bytes, which settles a weak definition two
    /// members of one key give.
    pub(super) digest: ContentHash,
}

/// The prefix of the debug aliases an emitter names by an object's key: they
/// change with every edit of the object, so no cell key reads them.
pub(super) const DEBUG_ALIAS: &[u8] = b"__hirsel_debug_";

const SYM_GLOBAL: u8 = 1 << 0;
const SYM_WEAK: u8 = 1 << 1;
const SYM_UNDEFINED: u8 = 1 << 2;
const SYM_HOME_SHIFT: u8 = 3;
const SYM_HOME_MASK: u8 = 0b111;

const HOME_UNKNOWN: u8 = 0;
const HOME_NONE: u8 = 1;
const HOME_UNDEFINED: u8 = 2;
const HOME_ABSOLUTE: u8 = 3;
const HOME_COMMON: u8 = 4;
const HOME_SECTION: u8 = 5;

#[derive(PartialEq)]
pub(super) struct Symbol {
    pub(super) address: u64,
    pub(super) name_hash: u64,
    pub(super) index: u32,
    name_start: usize,
    name_len: u32,
    home_section: u32,
    flags: u8,
}

impl Symbol {
    pub(super) fn global(&self) -> bool {
        self.flags & SYM_GLOBAL != 0
    }

    pub(super) fn weak(&self) -> bool {
        self.flags & SYM_WEAK != 0
    }

    pub(super) fn undefined(&self) -> bool {
        self.flags & SYM_UNDEFINED != 0
    }

    pub(super) fn home(&self) -> SymbolSection {
        match (self.flags >> SYM_HOME_SHIFT) & SYM_HOME_MASK {
            HOME_UNKNOWN => SymbolSection::Unknown,
            HOME_NONE => SymbolSection::None,
            HOME_UNDEFINED => SymbolSection::Undefined,
            HOME_ABSOLUTE => SymbolSection::Absolute,
            HOME_COMMON => SymbolSection::Common,
            HOME_SECTION => {
                SymbolSection::Section(object::SectionIndex(self.home_section as usize))
            }
            _ => unreachable!("valid symbol section encoding"),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Function {
    pub(super) address: u64,
    pub(super) size: u64,
    pub(super) name: SymbolIndex,
}

pub(super) struct Section {
    pub(super) index: u32,
    pub(super) name: Box<str>,
    pub(super) kind: SectionKind,
    pub(super) retained: bool,
    pub(super) address: u64,
    pub(super) align: u64,
    pub(super) size: u64,
    /// Byte range inside the owning object's `raw` bytes, or the read error.
    pub(super) data: Result<Range<usize>, String>,
    pub(super) relocations: Box<[Reloc]>,
    pub(super) functions: Box<[Function]>,
    pub(super) displacements: OnceLock<Box<[(u64, u8)]>>,
    /// Content digest for deduplicable private, zero-relocation read-only constant
    /// sections (excluding ELF `SHF_MERGE`), computed in Pass 1 without retaining bytes.
    pub(super) dedup_digest: Option<ContentHash>,
}

const RELOC_TARGET_MASK: u8 = 0b11;
const RELOC_TARGET_SYMBOL: u8 = 0;
const RELOC_TARGET_SECTION: u8 = 1;
const RELOC_TARGET_OTHER: u8 = 2;

const RELOC_FLAGS_SHIFT: u8 = 2;
const RELOC_FLAGS_MASK: u8 = 0b11;
const RELOC_FLAGS_ELF: u8 = 0;
const RELOC_FLAGS_MACHO: u8 = 1;
const RELOC_FLAGS_OTHER: u8 = 2;

const RELOC_MACHO_PCREL: u8 = 1 << 4;
const RELOC_MACHO_LEN_SHIFT: u8 = 5;
const RELOC_MACHO_LEN_MASK: u8 = 0b11;
const RELOC_RIP_LOAD: u8 = 1 << 7;

pub(super) const MACHO_SUB_NONE: u8 = 0;
pub(super) const MACHO_SUB_LOW12_ADD: u8 = 1;
pub(super) const MACHO_SUB_LOW12_LOAD: u8 = 2;
pub(super) const MACHO_SUB_DATA_ERR: u8 = 3;
pub(super) const MACHO_SUB_OUTSIDE: u8 = 4;
pub(super) const MACHO_SUB_SHORT_WORD: u8 = 5;
pub(super) const MACHO_SUB_SHORT_INSN: u8 = 6;
pub(super) const MACHO_SUB_UNSUPPORTED: u8 = 7;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Reloc {
    pub(super) site: u64,
    pub(super) addend: i64,
    r_type: u32,
    target: u32,
    subtractor: u32,
    bits: u8,
    pub(super) macho_sub: u8,
}

impl Reloc {
    pub(super) fn flags(&self) -> RelocationFlags {
        match (self.bits >> RELOC_FLAGS_SHIFT) & RELOC_FLAGS_MASK {
            RELOC_FLAGS_ELF => RelocationFlags::Elf {
                r_type: elf::RelocationType(self.r_type),
            },
            RELOC_FLAGS_MACHO => RelocationFlags::MachO {
                r_type: object::macho::RelocationType(self.r_type as u8),
                r_pcrel: self.bits & RELOC_MACHO_PCREL != 0,
                r_length: (self.bits >> RELOC_MACHO_LEN_SHIFT) & RELOC_MACHO_LEN_MASK,
            },
            _ => RelocationFlags::Generic {
                kind: object::RelocationKind::Unknown,
                encoding: object::RelocationEncoding::Generic,
                size: 0,
            },
        }
    }

    pub(super) fn target(&self) -> RelocationTarget {
        match self.bits & RELOC_TARGET_MASK {
            RELOC_TARGET_SYMBOL => RelocationTarget::Symbol(SymbolIndex(self.target as usize)),
            RELOC_TARGET_SECTION => {
                RelocationTarget::Section(object::SectionIndex(self.target as usize))
            }
            _ => RelocationTarget::Absolute,
        }
    }

    pub(super) fn subtractor(&self) -> Option<SymbolIndex> {
        (self.subtractor != u32::MAX).then_some(SymbolIndex(self.subtractor as usize))
    }

    pub(super) fn rip_load(&self) -> bool {
        self.bits & RELOC_RIP_LOAD != 0
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SectionKind {
    Band(Band),
    Writable,
    Tls,
}

fn subslice_range(raw: &[u8], slice: &[u8]) -> Result<Range<usize>, String> {
    if slice.is_empty() {
        return Ok(0..0);
    }
    let base = raw.as_ptr() as usize;
    let ptr = slice.as_ptr() as usize;
    let start = ptr
        .checked_sub(base)
        .ok_or_else(|| "section bytes outside object buffer".to_owned())?;
    let end = start
        .checked_add(slice.len())
        .filter(|&end| end <= raw.len())
        .ok_or_else(|| "section bytes exceed object buffer".to_owned())?;
    Ok(start..end)
}

fn predecode_macho(
    r_type: object::macho::RelocationType,
    r_pcrel: bool,
    r_length: u8,
    site: u64,
    raw_addend: i64,
    data: Result<&[u8], &String>,
) -> (i64, u8) {
    use object::macho::*;
    let Ok(sec_bytes) = data else {
        return (raw_addend, MACHO_SUB_DATA_ERR);
    };
    let Some(bytes) = usize::try_from(site).ok().and_then(|i| sec_bytes.get(i..)) else {
        return (raw_addend, MACHO_SUB_OUTSIDE);
    };
    if (r_type, r_pcrel, r_length) == (ARM64_RELOC_UNSIGNED, false, 3) {
        let Some(field) = bytes.first_chunk::<8>() else {
            return (raw_addend, MACHO_SUB_SHORT_WORD);
        };
        return (
            i64::from_le_bytes(*field).wrapping_add(raw_addend),
            MACHO_SUB_NONE,
        );
    }
    let Some(field) = bytes.first_chunk::<4>() else {
        return (raw_addend, MACHO_SUB_SHORT_INSN);
    };
    let word = u32::from_le_bytes(*field);
    match (r_type, r_pcrel, r_length) {
        (ARM64_RELOC_BRANCH26, true, 2) => (
            raw_addend + i64::from(((word << 6) as i32) >> 4),
            MACHO_SUB_NONE,
        ),
        (ARM64_RELOC_GOT_LOAD_PAGE21, true, 2) | (ARM64_RELOC_GOT_LOAD_PAGEOFF12, false, 2) => {
            (raw_addend, MACHO_SUB_NONE)
        }
        (ARM64_RELOC_PAGE21, true, 2) => {
            let imm = ((word >> 5) & 0x7ffff) << 2 | ((word >> 29) & 3);
            (
                raw_addend + ((i64::from(imm) << 43 >> 43) << 12),
                MACHO_SUB_NONE,
            )
        }
        (ARM64_RELOC_PAGEOFF12, false, 2) if word & 0x7fc0_0000 == 0x1100_0000 => (
            raw_addend + i64::from((word >> 10) & 0xfff),
            MACHO_SUB_LOW12_ADD,
        ),
        (ARM64_RELOC_PAGEOFF12, false, 2) if word & 0x3b00_0000 == 0x3900_0000 => {
            let scale = if word & 0xc480_0000 == 0x0480_0000 {
                4
            } else {
                word >> 30
            };
            (
                raw_addend + (i64::from((word >> 10) & 0xfff) << scale),
                MACHO_SUB_LOW12_LOAD,
            )
        }
        _ => (raw_addend, MACHO_SUB_UNSUPPORTED),
    }
}

impl MemberHeader {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, String> {
        Self::parse_with(bytes, None)
    }

    fn parse_with(
        bytes: &[u8],
        backing: Option<Arc<dyn AsRef<[u8]> + Send + Sync>>,
    ) -> Result<Self, String> {
        let file = object::File::parse(bytes).map_err(|e| e.to_string())?;
        let format =
            crate::native_debug::object_format(file.format()).map_err(|e| e.to_string())?;
        let mut sections: Vec<(Section, Vec<Function>, bool)> = Vec::new();
        for section in file.sections() {
            let name = section.name().map_err(|e| e.to_string())?;
            let (kind, ro_const_eligible) = match section.flags() {
                SectionFlags::Elf { sh_flags, .. } => {
                    if !sh_flags.contains(elf::SHF_ALLOC) || name.starts_with(".eh_frame") {
                        continue;
                    } else if sh_flags.contains(elf::SHF_TLS) {
                        (SectionKind::Tls, false)
                    } else if sh_flags.contains(elf::SHF_EXECINSTR) {
                        (SectionKind::Band(Band::Text), false)
                    } else if !sh_flags.contains(elf::SHF_WRITE)
                        || name.starts_with(".data.rel.ro")
                        || name.starts_with(".bss")
                    {
                        let eligible = !sh_flags.contains(elf::SHF_WRITE)
                            && !sh_flags.contains(elf::SHF_MERGE)
                            && !name.starts_with(".bss");
                        (SectionKind::Band(Band::Data), eligible)
                    } else {
                        (SectionKind::Writable, false)
                    }
                }
                SectionFlags::MachO { flags, .. } => {
                    if flags.contains(object::macho::S_ATTR_DEBUG)
                        || matches!(name, "__eh_frame" | "__compact_unwind")
                    {
                        continue;
                    }
                    match (
                        section.segment_name().map_err(|e| e.to_string())?,
                        section.kind(),
                    ) {
                        (Some("__TEXT"), object::SectionKind::Text) => {
                            (SectionKind::Band(Band::Text), false)
                        }
                        (
                            Some("__TEXT" | "__DATA_CONST"),
                            object::SectionKind::ReadOnlyData | object::SectionKind::ReadOnlyString,
                        ) => (SectionKind::Band(Band::Data), true),
                        (Some("__DATA" | "__DATA_CONST"), object::SectionKind::Data)
                            if name == "__const" =>
                        {
                            (SectionKind::Band(Band::Data), true)
                        }
                        (
                            _,
                            object::SectionKind::Tls
                            | object::SectionKind::UninitializedTls
                            | object::SectionKind::TlsVariables,
                        ) => (SectionKind::Tls, false),
                        _ => (SectionKind::Writable, false),
                    }
                }
                flags => return refuse(format_args!("unsupported section flags {flags:?}")),
            };
            let data = section.data().map_err(|e| e.to_string());
            let data_range = data
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|slice| subslice_range(bytes, slice));
            let mut relocations = Vec::new();
            for (site, relocation) in section.relocations() {
                let rip_load = site
                    .checked_sub(2)
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|i| data.as_ref().ok()?.get(i))
                    == Some(&0x8b);
                let (target_kind, target) = match relocation.target() {
                    RelocationTarget::Symbol(i) => (
                        RELOC_TARGET_SYMBOL,
                        u32::try_from(i.0).map_err(|_| "relocation symbol index exceeds u32")?,
                    ),
                    RelocationTarget::Section(i) => (
                        RELOC_TARGET_SECTION,
                        u32::try_from(i.0).map_err(|_| "relocation section index exceeds u32")?,
                    ),
                    _ => (RELOC_TARGET_OTHER, 0),
                };
                let (flags_bits, r_type, addend, macho_sub) = match relocation.flags() {
                    RelocationFlags::Elf { r_type } => (
                        RELOC_FLAGS_ELF << RELOC_FLAGS_SHIFT,
                        r_type.0,
                        relocation.addend(),
                        MACHO_SUB_NONE,
                    ),
                    RelocationFlags::MachO {
                        r_type,
                        r_pcrel,
                        r_length,
                    } if r_length <= RELOC_MACHO_LEN_MASK => {
                        let (addend, macho_sub) = predecode_macho(
                            r_type,
                            r_pcrel,
                            r_length,
                            site,
                            relocation.addend(),
                            data.as_deref(),
                        );
                        (
                            (RELOC_FLAGS_MACHO << RELOC_FLAGS_SHIFT)
                                | if r_pcrel { RELOC_MACHO_PCREL } else { 0 }
                                | (r_length << RELOC_MACHO_LEN_SHIFT),
                            u32::from(r_type.0),
                            addend,
                            macho_sub,
                        )
                    }
                    _ => (
                        RELOC_FLAGS_OTHER << RELOC_FLAGS_SHIFT,
                        0,
                        relocation.addend(),
                        MACHO_SUB_NONE,
                    ),
                };
                let subtractor = match relocation.subtractor() {
                    Some(i) => {
                        let index = u32::try_from(i.0)
                            .ok()
                            .filter(|&n| n != u32::MAX)
                            .ok_or("relocation subtractor index exceeds u32")?;
                        index
                    }
                    None => u32::MAX,
                };
                let bits = target_kind | flags_bits | if rip_load { RELOC_RIP_LOAD } else { 0 };
                relocations.push(Reloc {
                    site,
                    addend,
                    r_type,
                    target,
                    subtractor,
                    bits,
                    macho_sub,
                });
            }
            let dedup_eligible = ro_const_eligible
                && relocations.is_empty()
                && section.size() > 0
                && data_range
                    .as_ref()
                    .is_ok_and(|range| range.len() as u64 == section.size());
            let index =
                u32::try_from(section.index().0).map_err(|_| "section index exceeds u32")?;
            sections.push((
                Section {
                    index,
                    name: name.into(),
                    kind,
                    retained: matches!(section.flags(), SectionFlags::Elf { sh_flags, .. } if sh_flags.contains(elf::SHF_GNU_RETAIN)),
                    address: section.address(),
                    align: section.align(),
                    size: section.size(),
                    data: data_range,
                    relocations: relocations.into_boxed_slice(),
                    functions: Box::new([]),
                    displacements: OnceLock::new(),
                    dedup_digest: None,
                },
                Vec::new(),
                dedup_eligible,
            ));
        }
        sections.sort_unstable_by_key(|(section, _, _)| section.index);

        let max_section_index = sections
            .last()
            .map_or(0, |(section, _, _)| section.index as usize + 1);
        let section_map_len =
            max_section_index.min(sections.len().saturating_mul(8).saturating_add(64));
        let mut section_map = vec![u32::MAX; section_map_len];
        for (pos, (section, _, _)) in sections.iter().enumerate() {
            if let Some(slot) = section_map.get_mut(section.index as usize) {
                *slot = pos as u32;
            }
        }

        let mut names = Vec::new();
        let mut symbols = Vec::new();
        for symbol in file.symbols() {
            let section_pos = symbol.section_index().and_then(|i| {
                if let Some(&pos) = section_map.get(i.0) {
                    return (pos != u32::MAX).then_some(pos as usize);
                }
                u32::try_from(i.0).ok().and_then(|idx| {
                    sections
                        .binary_search_by_key(&idx, |(s, _, _)| s.index)
                        .ok()
                })
            });
            if symbol.is_global()
                && !symbol.is_undefined()
                && let Some(pos) = section_pos
            {
                sections[pos].2 = false;
            }
            let address = symbol
                .address()
                .checked_sub(section_pos.map_or(0, |pos| sections[pos].0.address))
                .ok_or("symbol before its section")?;
            let raw = symbol.name_bytes().map_err(|e| e.to_string())?;
            let name = match format {
                ObjectFormat::Elf => raw,
                ObjectFormat::MachO => raw.strip_prefix(b"_").unwrap_or(raw),
            };
            let name_start = if backing.is_some() {
                subslice_range(bytes, name)?.start
            } else {
                let start = names.len();
                names.extend_from_slice(name);
                start
            };
            let name_len = u32::try_from(name.len()).map_err(|_| "symbol name exceeds 4 GiB")?;
            let name_hash = fx_hash_bytes(name);
            let (home_kind, home_section) = match symbol.section() {
                SymbolSection::Unknown => (HOME_UNKNOWN, 0),
                SymbolSection::None => (HOME_NONE, 0),
                SymbolSection::Undefined => (HOME_UNDEFINED, 0),
                SymbolSection::Absolute => (HOME_ABSOLUTE, 0),
                SymbolSection::Common => (HOME_COMMON, 0),
                SymbolSection::Section(i) => (
                    HOME_SECTION,
                    u32::try_from(i.0).map_err(|_| "symbol section index exceeds u32")?,
                ),
                _ => (HOME_UNKNOWN, 0),
            };
            let mut flags = home_kind << SYM_HOME_SHIFT;
            if symbol.is_global() {
                flags |= SYM_GLOBAL;
            }
            if symbol.is_weak() {
                flags |= SYM_WEAK;
            }
            if symbol.is_undefined() {
                flags |= SYM_UNDEFINED;
            }
            let sym_index =
                u32::try_from(symbol.index().0).map_err(|_| "symbol index exceeds u32")?;
            symbols.push(Symbol {
                address,
                name_hash,
                index: sym_index,
                name_start,
                name_len,
                home_section,
                flags,
            });
            if symbol.kind() == object::SymbolKind::Text
                && let Some(pos) = section_pos
            {
                sections[pos].1.push(Function {
                    address,
                    size: symbol.size(),
                    name: symbol.index(),
                });
            }
        }
        symbols.sort_unstable_by_key(|s| s.index);

        let sections = sections
            .into_iter()
            .map(|(mut section, mut functions, dedup_eligible)| {
                if dedup_eligible && let Ok(range) = &section.data {
                    section.dedup_digest = Some(ContentHash::of_bytes(&bytes[range.clone()]));
                }
                match format {
                    ObjectFormat::Elf => (),
                    ObjectFormat::MachO => {
                        // Mach-O nlist entries have no size. Function extents end at the
                        // next text symbol (or section end), regardless of its nlist order.
                        functions.sort_by_key(|f| f.address);
                        functions.dedup_by_key(|f| f.address);
                        let mut end = section.size;
                        for function in functions.iter_mut().rev() {
                            function.size = end
                                .checked_sub(function.address)
                                .ok_or("function outside text")?;
                            end = function.address;
                        }
                    }
                }
                section.functions = functions.into_boxed_slice();
                Ok(section)
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_boxed_slice();

        let backing = backing.unwrap_or_else(|| Arc::new(names.into_boxed_slice()));
        let digest = ContentHash::of_bytes(bytes);
        let mut defined: Vec<&[u8]> = symbols
            .iter()
            .filter(|symbol| symbol.global() && !symbol.undefined())
            .map(|symbol| {
                &backing.as_ref().as_ref()[symbol.name_start..][..symbol.name_len as usize]
            })
            .filter(|name| !name.starts_with(DEBUG_ALIAS))
            .collect();
        defined.sort_unstable();
        defined.dedup();
        let key = if defined.is_empty() {
            ContentHash::of_parts("hirsel.link.member.bytes", [&digest.0[..]])
        } else {
            ContentHash::of_parts("hirsel.link.member", defined)
        };
        Ok(Self {
            format,
            arch: file.architecture(),
            backing,
            symbols: symbols.into_boxed_slice(),
            sections,
            section_map: section_map.into_boxed_slice(),
            key,
            digest,
        })
    }

    pub(super) fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub(super) fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub(super) fn symbol_name(&self, symbol: &Symbol) -> &[u8] {
        let start = symbol.name_start;
        &self.backing.as_ref().as_ref()[start..start + symbol.name_len as usize]
    }

    pub(super) fn symbol_hashed_name(&self, symbol: &Symbol) -> PrehashedName<'_> {
        PrehashedName {
            hash: symbol.name_hash,
            bytes: self.symbol_name(symbol),
        }
    }

    pub(super) fn section_pos_opt(&self, n: usize) -> Option<usize> {
        if let Some(&pos) = self.section_map.get(n) {
            return (pos != u32::MAX).then_some(pos as usize);
        }
        let key = u32::try_from(n).ok()?;
        self.sections
            .binary_search_by_key(&key, |section| section.index)
            .ok()
    }

    pub(super) fn section_pos(&self, n: usize) -> Result<usize, String> {
        self.section_pos_opt(n)
            .ok_or_else(|| "a reference into an unallocated or missing section".into())
    }

    pub(super) fn section(&self, n: usize) -> Result<&Section, String> {
        self.section_pos(n).map(|pos| &self.sections[pos])
    }

    pub(super) fn section_at(&self, pos: usize) -> &Section {
        &self.sections[pos]
    }

    pub(super) fn symbol(&self, index: SymbolIndex) -> Result<&Symbol, String> {
        let key = u32::try_from(index.0).map_err(|_| "invalid object symbol index")?;
        if let Some(first) = self.symbols.first()
            && let Some(offset) = key.checked_sub(first.index)
            && let Some(sym) = self.symbols.get(offset as usize)
            && sym.index == key
        {
            return Ok(sym);
        }
        self.symbols
            .binary_search_by_key(&key, |s| s.index)
            .ok()
            .map(|pos| &self.symbols[pos])
            .ok_or_else(|| "invalid object symbol index".into())
    }
}

impl LinkMember {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        Self::read_shared(Arc::from(bytes))
    }

    pub fn read_shared(raw: Arc<[u8]>) -> Result<Self, String> {
        Self::read_backed(raw)
    }

    /// Retain the object's byte owner, for example an immutable mapped pack entry.
    pub fn read_backed(raw: impl AsRef<[u8]> + Send + Sync + 'static) -> Result<Self, String> {
        let raw: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(raw);
        let header = MemberHeader::parse_with(raw.as_ref().as_ref(), Some(Arc::clone(&raw)))?;
        Ok(Self { header })
    }

    /// Decode a batch of shared object buffers in parallel via `hirsel_guard::in_order`,
    /// preserving input order and returning the first error in input order.
    pub fn read_all_shared(objects: Vec<Arc<[u8]>>) -> Result<Vec<Arc<Self>>, String> {
        if objects.len() <= 1 || hirsel_guard::jobs() <= 1 {
            return objects
                .into_iter()
                .map(|raw| Self::read_shared(raw).map(Arc::new))
                .collect();
        }
        let chunk_size = chunk_size_for(objects.len(), 8);
        let mut chunks = Vec::with_capacity(objects.len().div_ceil(chunk_size));
        let mut iter = objects.into_iter();
        loop {
            let chunk: Vec<_> = iter.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            chunks.push(chunk);
        }
        let decoded = parallel_in_order(chunks, |chunk| {
            chunk
                .into_iter()
                .map(|raw| Self::read_shared(raw).map(Arc::new))
                .collect::<Result<Vec<_>, _>>()
        })?;
        Ok(decoded.into_iter().flatten().collect())
    }

    pub fn raw_bytes(&self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        Arc::clone(&self.header.backing)
    }

    pub(crate) fn raw(&self) -> &[u8] {
        self.header.backing.as_ref().as_ref()
    }

    pub(super) fn format(&self) -> ObjectFormat {
        self.header.format
    }

    pub(super) fn arch(&self) -> object::Architecture {
        self.header.arch
    }

    pub(super) fn symbols(&self) -> &[Symbol] {
        self.header.symbols()
    }

    pub(super) fn sections(&self) -> &[Section] {
        self.header.sections()
    }

    pub(super) fn symbol_name(&self, symbol: &Symbol) -> &[u8] {
        self.header.symbol_name(symbol)
    }

    pub(super) fn section(&self, n: usize) -> Result<&Section, String> {
        self.header.section(n)
    }

    pub(super) fn section_bytes(&self, section: &Section) -> Result<&[u8], String> {
        section.bytes_in(self.raw())
    }

    pub(super) fn rip_fields<'a>(&self, section: &'a Section) -> Result<&'a [(u64, u8)], String> {
        if let Some(fields) = section.displacements.get() {
            return Ok(fields);
        }
        let computed = section.compute_rip_fields(self.section_bytes(section)?)?;
        Ok(section.displacements.get_or_init(|| computed))
    }
}

impl Section {
    /// The band of a kept section. A slab host keeps its data writable, so a slab
    /// link places writable data there too.
    pub(super) fn band(&self, object: usize, writable: bool) -> Result<Band, String> {
        match self.kind {
            SectionKind::Band(band) => Ok(band),
            SectionKind::Writable if writable => Ok(Band::Data),
            SectionKind::Writable => refuse(format_args!(
                "object {object} has writable data section {}",
                self.name
            )),
            SectionKind::Tls => refuse(format_args!("thread-local section {}", self.name)),
        }
    }

    pub(super) fn band_len(&self, band: Band) -> u64 {
        match &self.data {
            Ok(range) if band == Band::Text || !range.is_empty() => range.len() as u64,
            _ => self.size,
        }
    }

    pub(super) fn bytes_in<'a>(&self, raw: &'a [u8]) -> Result<&'a [u8], String> {
        let range = self.data.as_ref().map_err(Clone::clone)?;
        raw.get(range.clone())
            .ok_or_else(|| "section bytes exceed object buffer".into())
    }

    pub(super) fn compute_rip_fields(&self, code: &[u8]) -> Result<Box<[(u64, u8)]>, String> {
        let boundaries = self
            .functions
            .iter()
            .flat_map(|f| [f.address, f.address.saturating_add(f.size)])
            .filter(|&offset| offset < code.len() as u64)
            .map(|offset| offset as usize)
            .collect();
        Ok(relocation::x86_rip_fields(code, boundaries))
    }
}
