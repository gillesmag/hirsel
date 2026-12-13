use super::*;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};

#[derive(Clone, Copy)]
pub(super) struct PrehashedName<'a> {
    pub(super) hash: u64,
    pub(super) bytes: &'a [u8],
}

impl<'a> PrehashedName<'a> {
    pub(super) fn from_bytes(bytes: &'a [u8]) -> Self {
        Self {
            hash: fx_hash_bytes(bytes),
            bytes,
        }
    }
}

impl PartialEq for PrehashedName<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.bytes == other.bytes
    }
}

impl Eq for PrehashedName<'_> {}

impl Hash for PrehashedName<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

#[derive(Default)]
pub(super) struct IdentityHasher(u64);

impl Hasher for IdentityHasher {
    fn write(&mut self, _bytes: &[u8]) {
        unreachable!("IdentityHasher hashes precomputed u64 digests only")
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

pub(super) type PrehashedMap<'a, V> =
    HashMap<PrehashedName<'a>, V, BuildHasherDefault<IdentityHasher>>;

pub(super) fn fx_hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(bytes);
    hasher.finish()
}

struct LinkErr(String);

impl From<std::io::Error> for LinkErr {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<String> for LinkErr {
    fn from(error: String) -> Self {
        Self(error)
    }
}

pub(super) fn chunk_size_for(len: usize, min_chunk: usize) -> usize {
    let jobs = hirsel_guard::jobs().max(1);
    (len / (jobs * 4)).max(min_chunk)
}

pub(super) fn parallel_in_order<T: Send, R: Send>(
    tasks: Vec<T>,
    run: impl Fn(T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    hirsel_guard::in_order(tasks, |task| run(task).map_err(LinkErr))
        .map_err(|LinkErr(message)| message)
}

pub(super) enum HeaderStore<'a> {
    Loaded(&'a [Arc<LinkMember>]),
    Streamed(Vec<MemberHeader>),
}

impl<'a> HeaderStore<'a> {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Loaded(objects) => objects.len(),
            Self::Streamed(headers) => headers.len(),
        }
    }

    pub(super) fn get(&self, index: usize) -> &MemberHeader {
        match self {
            Self::Loaded(objects) => &objects[index].header,
            Self::Streamed(headers) => &headers[index],
        }
    }
}

pub(super) struct ResolvedLink<'a> {
    pub(super) headers: &'a HeaderStore<'a>,
    pub(super) globals: PrehashedMap<'a, (usize, SymbolIndex, bool)>,
    pub(super) at: Placement,
    pub(super) imports: Imports,
    pub(super) hosts: PrehashedMap<'a, u32>,
}

const BAND_NONE: u8 = 0;
const BAND_TEXT: u8 = 1;
const BAND_DATA: u8 = 2;

#[derive(Clone, Copy, Default)]
struct SectionPlace {
    start: u64,
    band: u8,
}

#[derive(Default)]
pub(super) struct Placement {
    member_section_offsets: Vec<usize>,
    places: Vec<SectionPlace>,
    rows: Vec<u32>,
    pub(super) row_count: u32,
    pub(super) pointers: FxHashMap<Target, u64>,
    pub(super) row_stubs: Vec<u64>,
}

pub(super) fn resolve_symbol<'a>(
    headers: &'a HeaderStore<'a>,
    global: impl Fn(PrehashedName<'a>) -> Option<(usize, SymbolIndex)>,
    imports: Imports,
    mut host_lookup: impl FnMut(PrehashedName<'a>) -> u32,
    object: usize,
    symbol: SymbolIndex,
    addend: i64,
) -> Result<Target, String> {
    let file = headers.get(object);
    let mut found = file.symbol(symbol)?;
    let mut home = object;
    if found.global() || found.undefined() {
        let name = file.symbol_hashed_name(found);
        match global(name) {
            Some((other, index)) => {
                home = other;
                found = headers.get(other).symbol(index)?;
            }
            None if imports != Imports::Rows => {
                return Ok(Target::Import(host_lookup(name)));
            }
            None => {
                let name = String::from_utf8_lossy(name.bytes);
                let Some(row) = hirsel_mod::row(&name) else {
                    return refuse(format_args!("import {name} is not in the row table"));
                };
                let class = ROWS[row as usize].1;
                if matches!(class, Class::Foreign | Class::Exec) {
                    return refuse(format_args!("the release reaches {name}"));
                }
                if addend != 0 {
                    return refuse(format_args!("an offset into import {name}"));
                }
                return Ok(Target::Import(row));
            }
        }
    }
    match found.home() {
        SymbolSection::Absolute => Ok(Target::Absolute(found.address.wrapping_add_signed(addend))),
        SymbolSection::Section(section) => {
            let offset = found.address.checked_add_signed(addend);
            match offset {
                Some(offset) => {
                    let pos = headers
                        .get(home)
                        .section_pos_opt(section.0)
                        .unwrap_or(MISSING_SECTION);
                    Ok(Target::Place((home, pos), offset))
                }
                None => refuse("a relocation before its section"),
            }
        }
        other => refuse(format_args!("a symbol in {other:?}")),
    }
}

impl<'a> ResolvedLink<'a> {
    pub(super) fn resolve(
        &self,
        object: usize,
        symbol: SymbolIndex,
        addend: i64,
    ) -> Result<Target, String> {
        resolve_symbol(
            self.headers,
            |name| {
                self.globals
                    .get(&name)
                    .map(|&(other, index, _)| (other, index))
            },
            self.imports,
            |name| {
                *self
                    .hosts
                    .get(&name)
                    .expect("Pass 1 recorded every reached host import")
            },
            object,
            symbol,
            addend,
        )
    }
}

impl Placement {
    pub(super) fn new(headers: &HeaderStore<'_>) -> Self {
        let mut offsets = Vec::with_capacity(headers.len() + 1);
        let mut total = 0usize;
        offsets.push(0);
        for i in 0..headers.len() {
            total += headers.get(i).sections().len();
            offsets.push(total);
        }
        Self {
            member_section_offsets: offsets,
            places: vec![SectionPlace::default(); total],
            rows: Vec::new(),
            row_count: 0,
            pointers: FxHashMap::default(),
            row_stubs: Vec::new(),
        }
    }

    #[inline]
    fn dense_index(&self, part: Part) -> Option<usize> {
        let (object, pos) = part;
        let start = *self.member_section_offsets.get(object)?;
        let end = *self.member_section_offsets.get(object + 1)?;
        let idx = start.checked_add(pos)?;
        (idx < end).then_some(idx)
    }

    #[inline]
    pub(super) fn band_of(&self, part: Part) -> Option<Band> {
        let place = self.places[self.dense_index(part)?];
        match place.band {
            BAND_TEXT => Some(Band::Text),
            BAND_DATA => Some(Band::Data),
            _ => None,
        }
    }

    #[inline]
    pub(super) fn start_of(&self, part: Part) -> Option<u64> {
        let place = self.places[self.dense_index(part)?];
        (place.band != BAND_NONE).then_some(place.start)
    }

    #[inline]
    pub(super) fn set_band(&mut self, part: Part, band: Band) {
        let idx = self.dense_index(part).expect("valid kept section index");
        self.places[idx].band = match band {
            Band::Text => BAND_TEXT,
            Band::Data => BAND_DATA,
        };
    }

    #[inline]
    pub(super) fn set_start(&mut self, part: Part, start: u64) {
        let idx = self.dense_index(part).expect("valid kept section index");
        self.places[idx].start = start;
    }

    pub(super) fn mark_row(&mut self, row: u32) {
        let idx = row as usize;
        if idx >= self.rows.len() {
            self.rows.resize(idx + 1, u32::MAX);
        }
        self.rows[idx] = 0;
    }

    pub(super) fn mark_row_stub(&mut self, row: u32) {
        let idx = row as usize;
        if idx >= self.row_stubs.len() {
            self.row_stubs.resize(idx + 1, u64::MAX);
        }
        self.row_stubs[idx] = 0;
    }

    pub(super) fn finalize_rows(&mut self, imports: Imports) -> Vec<u32> {
        let mut ordered = Vec::new();
        for (row, slot) in self.rows.iter_mut().enumerate() {
            if *slot != u32::MAX {
                *slot = match imports {
                    Imports::Rows => row as u32,
                    Imports::Host | Imports::Executable => ordered.len() as u32,
                };
                ordered.push(row as u32);
            }
        }
        self.row_count = match imports {
            Imports::Rows => ROWS.len() as u32,
            Imports::Host | Imports::Executable => ordered.len() as u32,
        };
        ordered
    }

    pub(super) fn finalize_row_stubs(&self) -> Vec<u32> {
        self.row_stubs
            .iter()
            .enumerate()
            .filter_map(|(row, &offset)| (offset != u64::MAX).then_some(row as u32))
            .collect()
    }

    #[inline]
    pub(super) fn row_slot(&self, row: u32) -> u32 {
        self.rows[row as usize]
    }

    #[inline]
    pub(super) fn row_slot_opt(&self, row: u32) -> Option<u32> {
        self.rows
            .get(row as usize)
            .copied()
            .filter(|&slot| slot != u32::MAX)
    }

    #[inline]
    pub(super) fn row_stub(&self, row: u32) -> u64 {
        self.row_stubs[row as usize]
    }

    pub(super) fn place(&self, target: Target) -> Result<(Band, u64), String> {
        let Target::Place(part, offset) = target else {
            unreachable!("only a place has an offset")
        };
        let Some(idx) = self.dense_index(part) else {
            return refuse("a reference into a section the image does not hold");
        };
        let place = self.places[idx];
        let band = match place.band {
            BAND_TEXT => Band::Text,
            BAND_DATA => Band::Data,
            _ => return refuse("a reference into a section the image does not hold"),
        };
        Ok((band, place.start + offset))
    }

    pub(super) fn slot(&self, target: Target) -> u64 {
        match target {
            Target::Import(row) => 8 * u64::from(self.row_slot(row)),
            _ => self.pointers[&target],
        }
    }
}

pub(super) fn expected_arch(arch: Arch) -> object::Architecture {
    match arch {
        Arch::X86_64 => object::Architecture::X86_64,
        Arch::Aarch64 => object::Architecture::Aarch64,
    }
}

pub(super) fn check_member_target(
    member: &MemberHeader,
    target: hirsel_core_layout::Target,
    expected: object::Architecture,
) -> Result<(), String> {
    if member.format != target.object_format() {
        return refuse(format_args!(
            "a {:?} object for {}",
            member.format,
            target.triple()
        ));
    }
    if member.arch != expected {
        return refuse(format_args!(
            "a {:?} object for {}",
            member.arch,
            target.triple()
        ));
    }
    Ok(())
}

pub(super) fn parse_headers_streaming<B, F>(
    member_count: usize,
    target: hirsel_core_layout::Target,
    expected: object::Architecture,
    load_member: &F,
) -> Result<Vec<MemberHeader>, String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    if member_count <= 1 || hirsel_guard::jobs() <= 1 {
        let mut headers = Vec::with_capacity(member_count);
        for i in 0..member_count {
            let raw = load_member(i)?;
            let parsed = MemberHeader::parse(raw.as_ref())?;
            drop(raw);
            check_member_target(&parsed, target, expected)?;
            headers.push(parsed);
        }
        return Ok(headers);
    }
    let chunk_size = chunk_size_for(member_count, 8);
    let ranges: Vec<std::ops::Range<usize>> = (0..member_count)
        .step_by(chunk_size)
        .map(|start| start..(start + chunk_size).min(member_count))
        .collect();
    let chunks = parallel_in_order(ranges, |range| {
        let mut out = Vec::with_capacity(range.len());
        for i in range {
            let raw = load_member(i)?;
            let parsed = MemberHeader::parse(raw.as_ref())?;
            drop(raw);
            check_member_target(&parsed, target, expected)?;
            out.push(parsed);
        }
        Ok(out)
    })?;
    let mut headers = Vec::with_capacity(member_count);
    for chunk in chunks {
        headers.extend(chunk);
    }
    Ok(headers)
}

pub struct Root<'a> {
    pub role: hirsel_mod::EntryRole,
    pub identity: Option<ContentHash>,
    pub symbol: &'a str,
    pub descriptor: Option<&'a str>,
    pub signature: ContentHash,
    pub waits: bool,
}

#[derive(Default)]
pub struct Binding {
    pub candidates: Vec<hirsel_mod::BindingCandidate>,
    pub accessors: [Option<ContentHash>; 3],
    pub schema: Option<ContentHash>,
    pub prepare: Option<hirsel_mod::PinnedDescriptor>,
    pub class_install: Option<hirsel_mod::PinnedDescriptor>,
    pub table: (u32, u32),
    pub table_type: Option<ContentHash>,
    pub handoff: Option<(ContentHash, ContentHash, ContentHash)>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Band {
    Text,
    Data,
}

pub(super) type Part = (usize, usize);

pub(super) const MISSING_SECTION: usize = usize::MAX;

/// The cells of each band start on a page past its stubs or slots, so neither the
/// rows a link reaches nor its alignments below a page move a cell.
pub(super) const PAGE: u64 = 4096;

#[derive(Clone, Copy)]
pub(super) enum DataCell {
    Section(Part, usize),
    Pointer(Target),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Target {
    Import(u32),
    Place(Part, u64),
    Absolute(u64),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Imports {
    Rows,
    Host,
    Executable,
}

#[derive(Clone, Copy)]
pub(super) struct Reference {
    pub(super) part: Part,
    pub(super) site: u64,
    pub(super) kind: Use,
    pub(super) target: Target,
    pub(super) addend: i64,
    pub(super) subtract: Option<Target>,
    pub(super) takes_address: bool,
}

pub(super) struct Applied {
    pub(super) text_fixups: std::ops::Range<usize>,
    pub(super) data_fixups: std::ops::Range<usize>,
}

pub(super) fn refuse<T>(reason: impl std::fmt::Display) -> Result<T, String> {
    Err(reason.to_string())
}

pub(super) fn offset32(value: u64, what: &str) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| format!("{what} exceeds a module's 4 GiB"))
}
