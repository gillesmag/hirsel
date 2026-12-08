//! `.hirsel-mod` v2 (PACK-2): the pointer-free release image a pack host installs.
//!
//! [`Image`] is what a compiler writes and [`Module`] is what a host reads. A module
//! arrives from a content store or a socket, so [`Module::parse`] checks every length,
//! offset, count, kind and identifier before a loader uses it.
//!
//! A module is a head, its [`Geometry`], a block table and the sections. The geometry
//! fixes every section's capacity, so a section that changes within its capacity moves
//! nothing after it. Fixups, spans and names are partitioned by the 64 KiB band block
//! their offset falls in. The block table holds a digest of each [`BLOCK`] of each
//! section, bound to its section, index, file offset and length, and the module digest
//! composes the head, geometry and table ([`digest`]).

use hirsel_core_ids::ContentHash;
use hirsel_core_layout::{Arch, Target};

mod assemble;
pub mod fixup;
mod geometry;
mod merkle;
mod read;
mod rows;
pub mod slab;
mod write;
pub use assemble::{Assembly, Refused, Source, Verified, assemble, named};
pub use geometry::{BLOCK, Block, Density, File, Geometry, Part, SectionId};
pub use write::{Dirty, ModuleFile, TextBand, WriteState, Written};

pub use read::{
    ACTIVATOR, BindingCandidate, BindingOperation, BindingTable, Descriptor, Handoff, InstallEntry,
    Malformed, Module, PinnedDescriptor, PrepareRecipe, RegistrationKind, ServingRecipe,
    has_bindings_getter,
};
pub use rows::{ROWS, private_runner_row};

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;

pub const MAGIC: [u8; 8] = *b"HIRMOD\0\x03";
/// The fixed head: the header fields, then the geometry's byte length and the
/// block count.
pub const HEADER: usize = 136;
pub const SECTIONS: usize = 10;
/// The import slots at the start of every module's data: the slot of row `r` is the
/// word at `8 * r`, so the prefix is a runtime ABI constant.
pub const SLOTS: usize = 8 * ROWS.len();
/// Request tape recording instrumentation in module code.
pub const RECORDING: u64 = 1;
/// All policy bits in a module header.
pub const POLICY: u64 = RECORDING;
pub const NO_DESCRIPTOR: u32 = u32::MAX;
/// The fixed words of a PROG-9 descriptor in a module's data: the distance from the
/// descriptor to its code, the length of its identity bytes and the distance from the
/// descriptor to its revision carrier. The identity bytes follow them.
pub const DESCRIPTOR: usize = 24;

pub(crate) const IMPORT: usize = 4;
pub(crate) const FIXUP: usize = 16;
pub(crate) const ENTRY: usize = 80;
/// A span's start and length, and the end of its name in its partition's names.
pub(crate) const SPAN: usize = 12;

/// An import row's class. A loader's mask is a set of these (PACK-7).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Class {
    Pure = 0,
    Metered = 1,
    Task = 2,
    Provider = 3,
    Foreign = 4,
    Exec = 5,
    Launch = 6,
}

/// A set of import classes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask(u8);

impl Mask {
    /// The mask of a pure-Hirsel pool.
    pub const PURE: Self = Self::of(&[Class::Pure, Class::Metered, Class::Task]);
    /// The mask of a pool with virtual providers.
    pub const PROVIDER: Self =
        Self::of(&[Class::Pure, Class::Metered, Class::Task, Class::Provider]);
    pub const fn of(classes: &[Class]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < classes.len() {
            bits |= 1 << classes[i] as u8;
            i += 1;
        }
        Self(bits)
    }
    pub const fn admits(self, class: Class) -> bool {
        self.0 & (1 << class as u8) != 0
    }

    /// PACK-7 admission for a runtime row, before the host binds its address.
    /// Only the launcher's serving installer can install Runner-only rows.
    pub fn admits_row(self, row: u32, serving: bool) -> bool {
        ROWS.get(row as usize)
            .is_some_and(|&(_, class)| self.admits(class))
            && (serving || !private_runner_row(row))
    }
}

/// The row a symbol names.
pub fn row(symbol: &str) -> Option<u32> {
    ROWS.binary_search_by(|(name, _)| (*name).cmp(symbol))
        .ok()
        .map(|i| i as u32)
}

/// The digest of the row table, one input of a runtime ABI digest.
pub fn rows_digest() -> ContentHash {
    let classes: Vec<[u8; 1]> = ROWS.iter().map(|(_, c)| [*c as u8]).collect();
    let parts = ROWS
        .iter()
        .zip(&classes)
        .flat_map(|((name, _), class)| [name.as_bytes(), &class[..]]);
    ContentHash::of_parts("hirsel.mod-rows.v1", parts)
}

/// The runtime ABI revision: the layouts and calling rules loaded code shares with the
/// runtime. A change to either adds one.
/// Revision 4 introduced PACK-14/15 typed export adapters (distinct from the
/// program-root ABI). Revision 5 introduced PACK-16 `Held` lowering, literal ownership
/// by an image's `CauseData` and stop custody. Revision 6 admits ordered Arc release
/// under the same metered class as the other Arc operations. Revision 7 admits
/// reading the current task's root byte limit under this class. Revision 8 uses
/// PROG-9 version 2 identities in native descriptors. Revision 9 requires PACK-15
/// callback custody for result places and mutable loans.
/// Revision 10 records callable and activation roles in the entry table.
/// Revision 11 binds the checked Store schema in a packed serving image.
/// Revision 12 carries the native capture recipe's plain bit on each binding candidate.
/// Revision 13 makes PROG-9 descriptors self-relative: their code and revision
/// words are distances from the descriptor, and a revision carrier holds its
/// bytes inline.
/// Revision 14 returns the kind and limit together from the metered byte-grant query.
/// Revision 15 retains registrations with live owners outside the checked rows.
/// Revision 16 identifies each binding operation and its closed capture type.
/// Revision 17 binds the same-image serving handoff to its closed result.
/// Revision 18 freezes the reusable-slot byte-bound fast path offsets in Context and SlotState.
/// Revision 19 binds the private class Install entry to the checked Serve member.
/// Revision 20 adds the one-shot Packed root Prepare entry.
/// Revision 21 uses PROG-9 version 3 identities in native code and descriptors.
pub const ABI: u32 = 21;

/// The runtime ABI digest of this build: [`ABI`] and the row table.
pub fn abi() -> ContentHash {
    ContentHash::of_parts(
        "hirsel.mod-abi.v1",
        [&ABI.to_le_bytes()[..], &rows_digest().0],
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Backend {
    Cranelift = 0,
    Llvm = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub target: Target,
    pub backend: Backend,
    pub policy: u64,
    pub abi: ContentHash,
    pub compiler: ContentHash,
    pub coreir: ContentHash,
    pub text_align: u32,
    pub data_align: u32,
    /// How the linker sized the cell tables and section capacities.
    pub density: Density,
}

impl Header {
    /// The module key: two modules with one key are the same code.
    pub fn key(&self) -> ContentHash {
        ContentHash::of_parts(
            "hirsel.mod-key.v2",
            [
                &(self.target.index() as u32).to_le_bytes()[..],
                &[self.backend as u8, self.density as u8],
                &self.policy.to_le_bytes(),
                &self.abi.0,
                &self.compiler.0,
                &self.coreir.0,
            ],
        )
    }
}

pub use geometry::digest;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Abs64Text = 1,
    Abs64Data = 2,
    Rel32Data = 3,
    PageData = 4,
    Low12AddData = 5,
    Low12LoadData = 6,
    Rel64Text = 7,
}

impl Kind {
    pub(crate) fn of(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Abs64Text,
            2 => Self::Abs64Data,
            3 => Self::Rel32Data,
            4 => Self::PageData,
            5 => Self::Low12AddData,
            6 => Self::Low12LoadData,
            7 => Self::Rel64Text,
            _ => return None,
        })
    }
    /// The patched field's width in bytes.
    pub const fn width(self) -> u32 {
        match self {
            Self::Abs64Text | Self::Abs64Data | Self::Rel64Text => 8,
            Self::Rel32Data | Self::PageData | Self::Low12AddData | Self::Low12LoadData => 4,
        }
    }
    /// Encode the page or low-12 address field of an AArch64 instruction.
    /// Both addresses must use the same coordinate system.
    pub fn patch_aarch64(self, old: u32, pc: u64, to: u64) -> Option<u32> {
        if pc % 4 != 0 {
            return None;
        }
        let low = (to & 0xfff) as u32;
        Some(match self {
            Kind::PageData => {
                let pages = (to >> 12) as i64 - (pc >> 12) as i64;
                if old & 0x9f00_0000 != 0x9000_0000 || !(-(1 << 20)..1 << 20).contains(&pages) {
                    return None;
                }
                let pages = pages as u32 & 0x1f_ffff;
                old & 0x9f00_001f | (pages & 3) << 29 | (pages >> 2) << 5
            }
            Kind::Low12AddData => {
                if old & 0x7fc0_0000 != 0x1100_0000 {
                    return None;
                }
                old & !(0xfff << 10) | low << 10
            }
            Kind::Low12LoadData => {
                if old & 0x3b00_0000 != 0x3900_0000 {
                    return None;
                }
                // A vector register's 128-bit access has size 0 and the high
                // operation bit set.
                let wide = old & 0x0480_0000 == 0x0480_0000;
                let scale = match (wide, old >> 30) {
                    (true, 0) => 4,
                    (true, _) => return None,
                    (false, size) => size,
                };
                if low & ((1 << scale) - 1) != 0 {
                    return None;
                }
                old & !(0xfff << 10) | (low >> scale) << 10
            }
            Kind::Abs64Text | Kind::Abs64Data | Kind::Rel64Text | Kind::Rel32Data => {
                return None;
            }
        })
    }
    /// Whether the kind is one `arch`'s text may carry.
    pub(crate) const fn text(self, arch: Arch) -> bool {
        let arm = matches!(
            self,
            Self::PageData | Self::Low12AddData | Self::Low12LoadData
        );
        match arch {
            Arch::X86_64 => matches!(self, Self::Rel32Data),
            Arch::Aarch64 => arm,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fixup {
    pub site: u32,
    pub kind: Kind,
    /// x86-64 `Rel32Data` only: bytes from the field to the end of its instruction.
    pub bias: u8,
    pub addend: i64,
}

pub const PREPARE: &str = "hirsel_pack_prepare";
pub const CLASS_INSTALL: &str = "hirsel_pack_class_install";
pub const SERVING_FACTORY: &str = "hirsel_pack_serve";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum EntryRole {
    Callable = 0,
    Activation = 1,
    LocalCallable = 2,
    Program = 3,
    ServingFactory = 4,
    ClassInstall = 5,
    Prepare = 6,
}

impl EntryRole {
    pub(crate) fn decode(word: u32) -> Option<Self> {
        Some(match word {
            0 => Self::Callable,
            1 => Self::Activation,
            2 => Self::LocalCallable,
            3 => Self::Program,
            4 => Self::ServingFactory,
            5 => Self::ClassInstall,
            6 => Self::Prepare,
            _ => return None,
        })
    }

    pub fn bindable(self) -> bool {
        matches!(self, Self::Callable | Self::LocalCallable)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub role: EntryRole,
    pub identity: ContentHash,
    pub signature: ContentHash,
    pub text: u32,
    pub descriptor: u32,
    pub waits: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub start: u32,
    pub length: u32,
}

/// A module to write. `data` excludes the [`SLOTS`], which the writer puts first;
/// every data offset in a fixup or entry counts them.
#[derive(Clone, Debug)]
pub struct Image<Text = Vec<u8>> {
    pub header: Header,
    pub text: Text,
    pub data: Vec<u8>,
    /// The rows the code imports, each through its slot.
    pub imports: Vec<u32>,
    pub text_fixups: Vec<Fixup>,
    pub data_fixups: Vec<Fixup>,
    pub entries: Vec<Entry>,
    pub spans: Vec<Span>,
    pub cfi: Vec<u8>,
    pub sites: Vec<u8>,
    pub names: Vec<String>,
}

impl<Text> Image<Text> {
    /// Replace the storage of the image's text band, keeping its other sections.
    pub fn map_text<T>(self, map: impl FnOnce(Text) -> T) -> Image<T> {
        let Self {
            header,
            text,
            data,
            imports,
            text_fixups,
            data_fixups,
            entries,
            spans,
            cfi,
            sites,
            names,
        } = self;
        Image {
            header,
            text: map(text),
            data,
            imports,
            text_fixups,
            data_fixups,
            entries,
            spans,
            cfi,
            sites,
            names,
        }
    }
}
