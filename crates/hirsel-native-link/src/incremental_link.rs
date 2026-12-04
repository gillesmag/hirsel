//! The resident development link: a resident compiler remembers its last
//! link's objects and the executable lld made of them, and links an edit
//! whose objects keep every section's size, every relocation and every
//! symbol (a symbol's name may change at the same length) by writing the
//! changed bytes into that executable in place, as Zig's incremental ELF
//! linker patches a changed atom where it already lies. The executable is
//! lld's for the new objects byte for byte: the layout, the symbol values
//! and every relocation's result are unchanged, and the bytes lld copies from
//! a section outside its relocations' fields are the section's own. Any other
//! edit, a link outside a resident compiler, and a release link (which folds
//! identical code) are linked by lld.
//!
//! A development ELF link collects unreferenced sections (`--gc-sections`),
//! and lld reports each one it removes; a full link's report is remembered
//! with it ([`Collection`]). The report names a section by its file and
//! name, and a compiler names every function's section alike, so among the
//! sections of one name the removed ones are those none of whose symbols
//! the image holds, when they are as many as the report counts. An edit
//! inside a removed section changes nothing lld wrote, so the patch passes
//! over it. What lld removes is a
//! function of the relocations, section headers and symbols, which a patched
//! edit keeps, and of the names it resolves and roots by. A local symbol's
//! name is neither, so a local renamed in a removed section is passed over
//! too. A renamed non-local symbol is linked by lld when its section was
//! removed, when either name is one the link keeps by (the entry,
//! `--undefined`, `__start_`/`__stop_`), or when another slot defines the
//! new name: any of these could make a removed section live or a live one
//! removed.
//!
//! The patch handles x86-64 ELF images and arm64 Mach-O images. A Mach-O
//! image also carries two digests of itself, its `LC_UUID` and its ad-hoc
//! code signature's page hashes. The patch derives both again as lld does,
//! so the patched image is still lld's byte for byte ([`macho`]).
//!
//! The patch never pads or moves a section: the executable stays the one a
//! full link of the same objects makes, so a build in an empty store and an
//! incremental build deliver the same bytes.
//!
//! The compiler defines every function weak, by its code identity, so a
//! function-body edit lies under a weak name. The linker keeps one definition
//! of a weak name, so the patch places a weak definition only where that
//! choice is provably the edited slot's ([`Previous::kept`]): no earlier slot
//! defines the name, no slot defines it strong, no input outside the slots
//! (the runtime, foreign archives, the C library or the system's stubs)
//! defines it, and the linker reads the slots in slot order. Any other weak
//! definition is linked by lld.
//!
//! Each working set remembers one link as part of the resident compiler's
//! retention budget. Once the compiler evicts a set, its next link is lld's.
use hirsel_core_ids::ContentHash;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::OnceCell;
use std::io;
use std::sync::Arc;

/// One object a link reads, in link order: bytes made for this link, or
/// checked bytes with the key they are a function of. The linker loads
/// every slot whole and in this order (the entry object, then the bundle's
/// members in order: `link_input::Bundle`), so among the slots the first
/// weak definition of a name is the one it keeps.
pub enum Slot<'a> {
    Bytes(&'a [u8]),
    Keyed((ContentHash, u64), &'a Arc<[u8]>),
}

/// What a full link collected (`--gc-sections`) and keeps by name. The
/// default is a link that collected nothing and names no root.
#[derive(Default)]
pub struct Collection {
    /// By slot, then by section name: how many of the slot's sections of
    /// that name lld removed. lld names a removed section by its file and
    /// its name, not by its index.
    removed: FxHashMap<usize, FxHashMap<Vec<u8>, usize>>,
    /// The names the link keeps, defines or resolves by, whatever the
    /// objects say (`link_closure::kept_names`).
    roots: FxHashSet<Vec<u8>>,
}

impl Collection {
    /// From ld.lld's `--print-gc-sections` report, one line for each input
    /// section it removed: `removing unused section <file>:(<section>)`.
    /// `slot` is the slot lld reads from the file it names so, `None` for an
    /// input outside the slots.
    pub fn of(
        report: &[u8],
        slot: &dyn Fn(&[u8]) -> Option<usize>,
        roots: impl IntoIterator<Item = Vec<u8>>,
    ) -> Self {
        let mut removed: FxHashMap<usize, FxHashMap<Vec<u8>, usize>> = FxHashMap::default();
        for line in report.split(|&b| b == b'\n') {
            let Some(section) = line
                .strip_prefix(b"removing unused section ")
                .and_then(|rest| rest.strip_suffix(b")"))
            else {
                continue;
            };
            let Some(at) = section.windows(2).rposition(|w| w == b":(") else {
                continue;
            };
            if let Some(slot) = slot(&section[..at]) {
                *removed
                    .entry(slot)
                    .or_default()
                    .entry(section[at + 2..].to_vec())
                    .or_default() += 1;
            }
        }
        Self {
            removed,
            roots: roots.into_iter().collect(),
        }
    }
    /// Whether the link keeps or resolves by `name` whatever refers to it:
    /// a root, or a section's `__start_`/`__stop_` bound.
    fn rooted(&self, name: &[u8]) -> bool {
        self.roots.contains(name) || name.starts_with(b"__start_") || name.starts_with(b"__stop_")
    }
    fn bytes(&self) -> u128 {
        let names = self.removed.values().flat_map(|names| names.keys());
        names
            .chain(&self.roots)
            .map(|name| name.len() as u128)
            .sum()
    }
}

struct Remembered {
    key: Option<(ContentHash, u64)>,
    bytes: Arc<[u8]>,
}

struct Previous {
    /// Every argument of the link that is not one of its objects.
    frame: ContentHash,
    objects: Vec<Remembered>,
    /// Publication may still hold the previous bytes when a new edit arrives.
    image: Arc<Vec<u8>>,
    format: Format,
    collection: Collection,
    /// Every slot's global definitions, made when a patch first asks which
    /// copy of a weak name the linker kept; `None` inside when a slot's
    /// symbols cannot be read.
    definitions: OnceCell<Option<Definitions>>,
    /// The names defined weak in a slot that an input outside the slots
    /// also defines; `None` inside when one of those inputs cannot be read.
    /// The frame names those inputs, so this holds until the next full link.
    outside: OnceCell<Option<FxHashSet<Vec<u8>>>>,
}

/// The inputs of a link besides its slots: the runtime, foreign archives and
/// the recipe's own binaries (the C library, its start files, the system's
/// text stubs).
pub type Outside<'a> = &'a dyn Fn(&mut dyn FnMut(&[u8])) -> Option<()>;

/// Each global name the slots define: the slots that define it, in slot
/// order, and whether each definition is weak.
#[derive(Default)]
struct Definitions(FxHashMap<Vec<u8>, Vec<(usize, bool)>>);

impl Definitions {
    fn of(objects: &[Remembered]) -> Option<Self> {
        let mut definitions = Self::default();
        for (n, object) in objects.iter().enumerate() {
            definitions.add(n, &object.bytes)?;
        }
        Some(definitions)
    }
    fn add(&mut self, slot: usize, object: &[u8]) -> Option<()> {
        for (name, weak) in globals(object)? {
            let slots = self.0.entry(name.to_vec()).or_default();
            let at = slots.partition_point(|&(n, _)| n < slot);
            slots.insert(at, (slot, weak));
        }
        Some(())
    }
    fn remove(&mut self, slot: usize, object: &[u8]) -> Option<()> {
        for (name, _) in globals(object)? {
            let slots = self.0.get_mut(name)?;
            slots.retain(|&(n, _)| n != slot);
            if slots.is_empty() {
                self.0.remove(name);
            }
        }
        Some(())
    }
}

/// The global and weak names an object defines, each with whether it is
/// weak.
fn globals(object: &[u8]) -> Option<Vec<(&[u8], bool)>> {
    if macho::Resident::is_macho(object) {
        return macho::globals(object);
    }
    let elf = Elf::parse(object)?;
    let (strings, symbols) = elf.symtab()?;
    symbols
        .iter()
        .filter(|s| s.shndx != 0 && matches!(s.info >> 4, STB_GLOBAL | STB_WEAK | STB_GNU_UNIQUE))
        .map(|s| Some((elf.string(&strings, s.name)?, s.info >> 4 == STB_WEAK)))
        .collect()
}

impl Previous {
    /// Whether the linker kept slot `slot`'s weak definition of `name`: the
    /// first definition among the slots is that slot's, every slot's is weak
    /// (lld keeps the first of weak definitions, and a strong one over them),
    /// and no input outside the slots defines it. A shared library's or a
    /// text stub's definition never displaces an object's, but it is counted
    /// too.
    fn kept(&self, outside: Outside<'_>, name: &[u8], slot: usize) -> bool {
        let Some(definitions) = self
            .definitions
            .get_or_init(|| Definitions::of(&self.objects))
        else {
            return false;
        };
        let Some(slots) = definitions.0.get(name) else {
            return false;
        };
        if slots[0].0 != slot || slots.iter().any(|&(_, weak)| !weak) {
            return false;
        }
        let Some(defined) = self
            .outside
            .get_or_init(|| outside_names(definitions, outside))
        else {
            return false;
        };
        !defined.contains(name)
    }
    /// Whether a slot defines the global `name`, in a section the image
    /// holds or in one lld removed; true when a slot's symbols cannot be
    /// read.
    fn defines(&self, name: &[u8]) -> bool {
        self.definitions
            .get_or_init(|| Definitions::of(&self.objects))
            .as_ref()
            .is_none_or(|definitions| definitions.0.contains_key(name))
    }
}

/// The names that a slot defines weak and an input outside the slots also
/// defines.
fn outside_names(definitions: &Definitions, outside: Outside<'_>) -> Option<FxHashSet<Vec<u8>>> {
    let mut names = FxHashSet::default();
    outside(&mut |name| {
        if definitions
            .0
            .get(name)
            .is_some_and(|slots| slots.iter().any(|&(_, weak)| weak))
        {
            names.insert(name.to_vec());
        }
    })?;
    Some(names)
}

/// What the patch knows of the remembered image, by its object format.
enum Format {
    /// An x86-64 ELF image's symbols, made by the first patch over it.
    Elf(OnceCell<Symbols>),
    /// An arm64 Mach-O image's seal and symbols ([`macho`]).
    MachO(Box<macho::Resident>),
}

/// A resident compiler's last development link: its objects and the
/// executable lld made of them, patched since by each edit it linked.
#[derive(Default)]
pub struct Incremental(Option<Previous>);

/// Why an incremental link needs a full link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decline {
    NoPredecessor,
    FrameChanged,
    UnplaceableEdit,
    ConflictingRenames,
}

impl Decline {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoPredecessor => "no_predecessor",
            Self::FrameChanged => "frame_changed",
            Self::UnplaceableEdit => "unplaceable_edit",
            Self::ConflictingRenames => "conflicting_renames",
        }
    }
}

impl Incremental {
    pub fn retained_bytes(&self) -> u128 {
        self.0.as_ref().map_or(0, |previous| {
            previous.image.capacity() as u128
                + previous.collection.bytes()
                + previous
                    .objects
                    .iter()
                    .map(|object| object.bytes.len() as u128)
                    .sum::<u128>()
        })
    }

    /// The executable lld would make of `objects` under `frame`, written
    /// over the remembered one, when only patchable edits separate them.
    pub fn patch(
        &mut self,
        frame: ContentHash,
        objects: &[Slot<'_>],
        outside: Outside<'_>,
    ) -> Result<Arc<Vec<u8>>, Decline> {
        let Some(previous) = self.0.as_mut() else {
            return Err(Decline::NoPredecessor);
        };
        if previous.frame != frame || previous.objects.len() != objects.len() {
            return Err(Decline::FrameChanged);
        }
        let mut changed = Vec::new();
        for (n, (slot, old)) in objects.iter().zip(&previous.objects).enumerate() {
            let new = match slot {
                Slot::Bytes(bytes) if *bytes == &*old.bytes => continue,
                Slot::Bytes(bytes) => Arc::from(*bytes),
                Slot::Keyed(key, _) if old.key == Some(*key) => continue,
                Slot::Keyed(_, bytes) => Arc::clone(bytes),
            };
            changed.push((n, new));
        }
        let mut edits = Vec::new();
        for (n, new) in &changed {
            let old = &previous.objects[*n].bytes;
            let kept = |name: &[u8]| previous.kept(outside, name, *n);
            let more = match &previous.format {
                Format::Elf(symbols) => {
                    let symbols =
                        symbols.get_or_init(|| Symbols::of(&previous.image).unwrap_or_default());
                    let link = Link {
                        kept: &kept,
                        removed: previous.collection.removed.get(n),
                        rooted: &|name| previous.collection.rooted(name),
                        defined: &|name| previous.defines(name),
                    };
                    edit(&previous.image, symbols, old, new, &link)
                }
                Format::MachO(resident) => resident.edit(&previous.image, old, new, &kept),
            };
            edits.extend(more.ok_or(Decline::UnplaceableEdit)?);
        }
        // Two renames to one name would make one symbol of two.
        let mut renamed = rustc_hash::FxHashSet::default();
        for edit in &edits {
            if let Edit::Rename(old, new) = edit
                && !(renamed.insert(old.clone()) && renamed.insert(new.clone()))
            {
                return Err(Decline::ConflictingRenames);
            }
        }
        if !edits.is_empty() {
            let image = Arc::make_mut(&mut previous.image);
            match &mut previous.format {
                Format::Elf(symbols) => {
                    let symbols = symbols.get_mut().unwrap();
                    for edit in edits {
                        match edit {
                            Edit::Bytes(at, bytes) => {
                                image[at..at + bytes.len()].copy_from_slice(&bytes)
                            }
                            Edit::Rename(old, new) => symbols.rename(image, &old, new),
                        }
                    }
                }
                Format::MachO(resident) => resident.apply(image, edits),
            }
        }
        if let Some(Some(definitions)) = previous.definitions.get_mut() {
            for (n, new) in &changed {
                if definitions
                    .remove(*n, &previous.objects[*n].bytes)
                    .and_then(|()| definitions.add(*n, new))
                    .is_none()
                {
                    previous.definitions = OnceCell::new();
                    break;
                }
            }
        }
        for (n, new) in changed {
            let key = match objects[n] {
                Slot::Bytes(_) => None,
                Slot::Keyed(key, _) => Some(key),
            };
            previous.objects[n] = Remembered { key, bytes: new };
        }
        Ok(Arc::clone(&previous.image))
    }

    /// Remember the executable lld made of `objects` under `frame`, and
    /// what that link collected.
    pub fn remember(
        &mut self,
        frame: ContentHash,
        objects: &[Slot<'_>],
        image: &Arc<Vec<u8>>,
        collection: Collection,
    ) -> io::Result<()> {
        self.0 = None;
        let format = if macho::Resident::is_macho(image) {
            match macho::Resident::of(image) {
                Some(resident) => Format::MachO(Box::new(resident)),
                None => return Ok(()),
            }
        } else {
            let Some(elf) = Elf::parse(image) else {
                return Ok(());
            };
            // A build ID is a digest of the whole image.
            if elf
                .sections()
                .any(|s| elf.name(&s) == b".note.gnu.build-id")
            {
                return Ok(());
            }
            Format::Elf(OnceCell::new())
        };
        let objects = objects
            .iter()
            .map(|slot| {
                Ok(match slot {
                    Slot::Bytes(bytes) => Remembered {
                        key: None,
                        bytes: Arc::from(*bytes),
                    },
                    Slot::Keyed(key, bytes) => Remembered {
                        key: Some(*key),
                        bytes: Arc::clone(bytes),
                    },
                })
            })
            .collect::<io::Result<_>>()?;
        self.0 = Some(Previous {
            frame,
            objects,
            image: Arc::clone(image),
            format,
            collection,
            definitions: OnceCell::new(),
            outside: OnceCell::new(),
        });
        Ok(())
    }
}

enum Edit {
    Bytes(usize, Vec<u8>),
    Rename(Vec<u8>, Vec<u8>),
}

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_NOTE: u32 = 7;
const SHT_NOBITS: u32 = 8;
const SHF_ALLOC: u64 = 0x2;
/// Flags under which lld reads a section's bytes rather than copying them,
/// or may drop or reorder it: MERGE, STRINGS, LINK_ORDER, GROUP, TLS,
/// COMPRESSED, EXCLUDE.
const SHF_READ: u64 = 0x10 | 0x20 | 0x80 | 0x200 | 0x400 | 0x800 | 0x8000_0000;
const STT_SECTION: u8 = 3;
const STT_FILE: u8 = 4;
const STT_TLS: u8 = 6;
const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;
const STB_GNU_UNIQUE: u8 = 10;
const STV_DEFAULT: u8 = 0;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Section {
    name: u32,
    kind: u32,
    flags: u64,
    addr: u64,
    offset: u64,
    size: u64,
    link: u32,
    info: u32,
    align: u64,
    entsize: u64,
}
impl Section {
    /// Every field but where the section's bytes and its name lie in its
    /// file.
    fn layout(&self) -> Section {
        Section {
            name: 0,
            offset: 0,
            ..*self
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Sym {
    name: u32,
    info: u8,
    other: u8,
    shndx: u16,
    value: u64,
    size: u64,
}

/// A little-endian x86-64 ELF64 file.
struct Elf<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    names: Section,
}
impl<'a> Elf<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        // ELFCLASS64, ELFDATA2LSB, EM_X86_64.
        if bytes.get(..6)? != b"\x7fELF\x02\x01" || u16_at(bytes, 0x12)? != 62 {
            return None;
        }
        let shoff = u64_at(bytes, 0x28)? as usize;
        let size = u16_at(bytes, 0x3a)? as usize;
        let count = u16_at(bytes, 0x3c)? as usize;
        let names = u16_at(bytes, 0x3e)? as usize;
        if size != 64 {
            return None;
        }
        let sections = (0..count)
            .map(|n| {
                let at = shoff + n * size;
                Some(Section {
                    name: u32_at(bytes, at)?,
                    kind: u32_at(bytes, at + 4)?,
                    flags: u64_at(bytes, at + 8)?,
                    addr: u64_at(bytes, at + 16)?,
                    offset: u64_at(bytes, at + 24)?,
                    size: u64_at(bytes, at + 32)?,
                    link: u32_at(bytes, at + 40)?,
                    info: u32_at(bytes, at + 44)?,
                    align: u64_at(bytes, at + 48)?,
                    entsize: u64_at(bytes, at + 56)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let names = *sections.get(names)?;
        Some(Self {
            bytes,
            sections,
            names,
        })
    }
    fn sections(&self) -> impl Iterator<Item = Section> + '_ {
        self.sections.iter().copied()
    }
    fn data(&self, section: &Section) -> Option<&'a [u8]> {
        if section.kind == SHT_NOBITS {
            return Some(&[]);
        }
        let start = section.offset as usize;
        self.bytes
            .get(start..start.checked_add(section.size as usize)?)
    }
    fn string(&self, table: &Section, at: u32) -> Option<&'a [u8]> {
        let data = self.data(table)?.get(at as usize..)?;
        Some(&data[..data.iter().position(|&b| b == 0)?])
    }
    fn name(&self, section: &Section) -> &'a [u8] {
        self.string(&self.names, section.name).unwrap_or_default()
    }
    /// The symbol table and its strings.
    fn symtab(&self) -> Option<(Section, Vec<Sym>)> {
        let table = self.sections().find(|s| s.kind == SHT_SYMTAB)?;
        let data = self.data(&table)?;
        let symbols = data
            .as_chunks::<24>()
            .0
            .iter()
            .map(|s| Sym {
                name: u32::from_le_bytes(s[0..4].try_into().unwrap()),
                info: s[4],
                other: s[5],
                shndx: u16::from_le_bytes(s[6..8].try_into().unwrap()),
                value: u64::from_le_bytes(s[8..16].try_into().unwrap()),
                size: u64::from_le_bytes(s[16..24].try_into().unwrap()),
            })
            .collect();
        Some((*self.sections.get(table.link as usize)?, symbols))
    }
}

/// The image's symbols by name: how many share it, and the last one's
/// index; and where the string table lies.
#[derive(Default)]
struct Symbols {
    by_name: rustc_hash::FxHashMap<Vec<u8>, (u32, usize)>,
    symbols: Vec<Sym>,
    strings: Section,
}
impl Symbols {
    fn of(image: &[u8]) -> Option<Self> {
        let elf = Elf::parse(image)?;
        let (strings, symbols) = elf.symtab()?;
        let mut by_name = rustc_hash::FxHashMap::default();
        for (n, symbol) in symbols.iter().enumerate() {
            let name = elf.string(&strings, symbol.name)?;
            if !name.is_empty() {
                let entry = by_name.entry(name.to_vec()).or_insert((0, n));
                *entry = (entry.0 + 1, n);
            }
        }
        Some(Self {
            by_name,
            symbols,
            strings,
        })
    }
    /// The one image symbol named `name`.
    fn unique(&self, name: &[u8]) -> Option<&Sym> {
        match self.by_name.get(name) {
            Some(&(1, n)) => Some(&self.symbols[n]),
            _ => None,
        }
    }
    fn rename(&mut self, image: &mut [u8], old: &[u8], new: Vec<u8>) {
        let (count, n) = self.by_name.remove(old).unwrap();
        let at = self.strings.offset as usize + self.symbols[n].name as usize;
        image[at..at + new.len()].copy_from_slice(&new);
        self.by_name.insert(new, (count, n));
    }
}

/// The bytes lld may write at and around a relocation's offset, by type;
/// None for a type this link does not patch around.
fn window(kind: u32) -> Option<(i64, i64)> {
    Some(match kind {
        0 => (0, 0),
        14 | 15 => (0, 1),
        12 | 13 => (0, 2),
        2 | 3 | 4 | 10 | 11 | 21 | 26 | 32 => (0, 4),
        1 | 16 | 17 | 18 | 24 | 25 | 27..=31 | 33 | 37 => (0, 8),
        // GOTPCREL, GOTPCRELX, REX_GOTPCRELX: relaxation rewrites the
        // opcode and REX prefix before the field.
        9 | 41 | 42 => (-3, 4),
        // TLS models: relaxation rewrites whole instruction sequences.
        19 | 20 | 22 | 23 | 34 | 35 | 43..=45 => (-16, 16),
        36 => (0, 16),
        _ => return None,
    })
}

/// What the remembered link says of an edited slot.
struct Link<'a> {
    /// Whether lld kept this slot's definition of a weak name.
    kept: &'a dyn Fn(&[u8]) -> bool,
    /// How many of the slot's sections of each name lld removed; `None`
    /// when it removed none.
    removed: Option<&'a FxHashMap<Vec<u8>, usize>>,
    /// Whether the link keeps or resolves by a name ([`Collection::rooted`]).
    rooted: &'a dyn Fn(&[u8]) -> bool,
    /// Whether a slot defines a global name ([`Previous::defines`]).
    defined: &'a dyn Fn(&[u8]) -> bool,
}

/// The edits that turn the image linked with `old` into the one lld links
/// with `new` in its place, if `new` differs from `old` only as this module
/// patches.
fn edit(
    image: &[u8],
    symbols: &Symbols,
    old: &[u8],
    new: &[u8],
    link: &Link<'_>,
) -> Option<Vec<Edit>> {
    let image = Elf::parse(image)?;
    let (o, n) = (Elf::parse(old)?, Elf::parse(new)?);
    // A section's name places it in the image and names it in lld's report;
    // where an object's string table holds the name does neither.
    if o.sections.len() != n.sections.len()
        || o.sections()
            .zip(n.sections())
            .any(|(a, b)| a.layout() != b.layout() || o.name(&a) != n.name(&b))
    {
        return None;
    }
    let (old_strings, old_symbols) = o.symtab()?;
    let (new_strings, new_symbols) = n.symtab()?;
    if old_symbols.len() != new_symbols.len() {
        return None;
    }
    // Whether the image holds a symbol named as one of the old object's
    // section `index`; `None` for a section that has no named symbol.
    let absent = std::cell::OnceCell::new();
    let absent = |index: usize| -> Option<bool> {
        let absent = absent.get_or_init(|| {
            let mut absent = vec![None; o.sections.len()];
            for symbol in &old_symbols {
                let name = o.string(&old_strings, symbol.name).unwrap_or_default();
                let at = absent.get_mut(symbol.shndx as usize);
                if let Some(at) = at.filter(|_| symbol.shndx != 0 && !name.is_empty()) {
                    *at = Some(*at != Some(false) && !symbols.by_name.contains_key(name));
                }
            }
            absent
        });
        *absent.get(index)?
    };
    // Whether lld removed the old object's section `index`. Its report
    // counts the removed sections of a name, and a compiler names every
    // function's section alike, so the image tells them apart: lld writes
    // the symbols of a section it keeps and none of one it removes. `None`
    // when the sections of that name without a symbol in the image are not
    // as many as the report counts.
    let removed = |index: usize| -> Option<bool> {
        let name = o.name(o.sections.get(index)?);
        let Some(&count) = link.removed.and_then(|removed| removed.get(name)) else {
            return Some(false);
        };
        let mut same = (0..o.sections.len()).filter(|&n| o.name(&o.sections[n]) == name);
        if same.clone().count() == count {
            return Some(true);
        }
        if symbols.symbols.is_empty() {
            return None;
        }
        same.try_fold(0, |n, s| Some(n + usize::from(absent(s)?)))
            .filter(|&n| n == count)
            .and_then(|_| absent(index))
    };
    let symtab_strings = o
        .sections()
        .position(|s| s.kind == SHT_SYMTAB)
        .map(|n| o.sections[n].link as usize)?;
    let mut edits = Vec::new();
    // Where each input section lies in the image, found once.
    let mut placed: rustc_hash::FxHashMap<usize, Option<usize>> = Default::default();
    let mut place = |index: usize| -> Option<usize> {
        *placed.entry(index).or_insert_with(|| {
            locate(
                &image,
                symbols,
                &o,
                &old_symbols,
                &old_strings,
                index,
                link.kept,
            )
        })
    };
    for (a, b) in old_symbols.iter().zip(&new_symbols) {
        let (an, bn) = (
            o.string(&old_strings, a.name)?,
            n.string(&new_strings, b.name)?,
        );
        if (Sym { name: 0, ..*a }) != (Sym { name: 0, ..*b }) {
            return None;
        }
        if an == bn {
            continue;
        }
        // A renamed symbol keeps its length and its definition, and is
        // never exported, so only its string in the image changes.
        let bind = a.info >> 4;
        if an.len() != bn.len()
            || a.shndx == 0
            || a.shndx >= 0xff00
            || !matches!(bind, STB_LOCAL | STB_GLOBAL)
            || (bind == STB_GLOBAL && a.other & 3 == STV_DEFAULT)
        {
            return None;
        }
        let local = bind == STB_LOCAL;
        if removed(a.shndx as usize)? {
            // lld wrote none of a removed section's symbols. A local name
            // resolves nothing, so the section stays removed; a global one
            // may be what another object names.
            if !local {
                return None;
            }
            continue;
        }
        // A global name the link keeps by, or that a removed section of
        // another slot defines, changes what lld resolves and removes.
        if !local && ((link.rooted)(an) || (link.rooted)(bn) || (link.defined)(bn)) {
            return None;
        }
        if symbols.by_name.contains_key(bn) {
            return None;
        }
        let at = place(a.shndx as usize)?;
        let held = symbols.unique(an)?;
        let section = image.sections.get(held.shndx as usize)?;
        if held.size != a.size
            || section.offset as usize + (held.value - section.addr) as usize
                != at + a.value as usize
            || image.string(&symbols.strings, held.name)? != an
        {
            return None;
        }
        // No other symbol's name lies in this one's string.
        let start = held.name as usize;
        if symbols
            .symbols
            .iter()
            .filter(|s| (start..=start + an.len()).contains(&(s.name as usize)))
            .count()
            != 1
        {
            return None;
        }
        edits.push(Edit::Rename(an.to_vec(), bn.to_vec()));
    }
    for (index, (section, other)) in o.sections().zip(n.sections()).enumerate() {
        let (a, b) = (o.data(&section)?, n.data(&other)?);
        if a == b || index == symtab_strings || section.kind == SHT_SYMTAB {
            continue;
        }
        // lld wrote none of a removed section's bytes.
        if removed(index)? {
            continue;
        }
        let name = o.name(&section);
        if !matches!(section.kind, SHT_PROGBITS | SHT_NOTE)
            || section.flags & SHF_READ != 0
            || name == b".eh_frame"
            || name.starts_with(b".note.gnu.property")
            || name.starts_with(b".note.GNU")
            || name.starts_with(b".debug")
        {
            return None;
        }
        let at = place(index)?;
        let mut fixed = vec![false; a.len()];
        for rela in o
            .sections()
            .filter(|r| r.kind == SHT_RELA && r.info as usize == index)
        {
            for entry in o.data(&rela)?.as_chunks::<24>().0 {
                let offset = u64::from_le_bytes(entry[0..8].try_into().unwrap()) as i64;
                let kind = u32::from_le_bytes(entry[8..12].try_into().unwrap());
                let (low, high) = window(kind)?;
                let (low, high) = (
                    (offset + low).max(0) as usize,
                    (offset + high).max(0) as usize,
                );
                for f in fixed.iter_mut().take(high.min(a.len())).skip(low) {
                    *f = true;
                }
            }
        }
        let held = image.bytes.get(at..at + a.len())?;
        let mut d = 0;
        while d < a.len() {
            if fixed[d] {
                if a[d] != b[d] {
                    return None;
                }
                d += 1;
                continue;
            }
            // lld copied this byte from the old object.
            if held[d] != a[d] {
                return None;
            }
            if a[d] == b[d] {
                d += 1;
                continue;
            }
            let start = d;
            while d < a.len() && !fixed[d] && a[d] != b[d] {
                if held[d] != a[d] {
                    return None;
                }
                d += 1;
            }
            edits.push(Edit::Bytes(at + start, b[start..d].to_vec()));
        }
    }
    Some(edits)
}

/// Where in the image lld put the old object's section `index`: by a
/// symbol in it that the image holds once, or, for a section outside
/// memory, by the image's one section of its name and size. A weak symbol
/// places it only when lld kept this object's definition (`kept`); lld
/// copies a section whose weak definitions it did not keep all the same.
fn locate(
    image: &Elf<'_>,
    symbols: &Symbols,
    object: &Elf<'_>,
    object_symbols: &[Sym],
    object_strings: &Section,
    index: usize,
    kept: &dyn Fn(&[u8]) -> bool,
) -> Option<usize> {
    let section = object.sections.get(index)?;
    if section.flags & SHF_ALLOC == 0 {
        let name = object.name(section);
        let mut same = image.sections().filter(|s| image.name(s) == name);
        let held = same.next()?;
        if same.next().is_some() || held.size != section.size || held.kind == SHT_NOBITS {
            return None;
        }
        return Some(held.offset as usize);
    }
    for symbol in object_symbols {
        let (bind, kind) = (symbol.info >> 4, symbol.info & 15);
        if symbol.shndx as usize != index
            || matches!(kind, STT_SECTION | STT_FILE | STT_TLS)
            || !matches!(bind, STB_LOCAL | STB_GLOBAL | STB_WEAK)
        {
            continue;
        }
        let name = object.string(object_strings, symbol.name)?;
        if name.is_empty() || name.starts_with(b".L") || (bind == STB_WEAK && !kept(name)) {
            continue;
        }
        let Some(held) = symbols.unique(name) else {
            continue;
        };
        let out = image.sections.get(held.shndx as usize)?;
        let start = held.value.checked_sub(symbol.value)?;
        if out.kind == SHT_NOBITS
            || out.flags & SHF_ALLOC == 0
            || start < out.addr
            || start + section.size > out.addr + out.size
        {
            return None;
        }
        return Some((out.offset + start - out.addr) as usize);
    }
    None
}

mod macho;
#[cfg(test)]
mod tests;
