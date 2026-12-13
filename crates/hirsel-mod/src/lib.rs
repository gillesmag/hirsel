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
pub use assemble::{
    Assembly, FileAssembly, Refused, Source, Verified, VerifiedDelta, VerifiedFile, assemble,
    assemble_file, assemble_with_mode, named, named_historical,
};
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
pub const HEADER: usize = 136;
pub const SECTIONS: usize = 10;
/// The import slots at the start of every module's data: the slot of row `r` is the
/// word at `8 * r`, so the prefix is a runtime ABI constant.
pub const SLOTS: usize = 8 * ROWS.len();
pub const RECORDING: u64 = 1;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask(u8);

impl Mask {
    pub const PURE: Self = Self::of(&[Class::Pure, Class::Metered, Class::Task]);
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

pub fn row(symbol: &str) -> Option<u32> {
    ROWS.binary_search_by(|(name, _)| (*name).cmp(symbol))
        .ok()
        .map(|i| i as u32)
}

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
pub const ABI: u32 = 21;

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
    Direct = 2,
}

impl Backend {
    pub const fn of(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Cranelift),
            1 => Some(Self::Llvm),
            2 => Some(Self::Direct),
            _ => None,
        }
    }

    pub const fn is_retired(self) -> bool {
        matches!(self, Self::Cranelift)
    }

    pub const fn required_density(self) -> Option<Density> {
        match self {
            Self::Direct => Some(Density::Edit),
            Self::Llvm => Some(Density::Packed),
            Self::Cranelift => None,
        }
    }

    pub const fn admits_density(self, density: Density) -> bool {
        match self {
            Self::Direct => matches!(density, Density::Edit),
            Self::Llvm => matches!(density, Density::Packed),
            Self::Cranelift => true,
        }
    }
}

/// Whether a module decode targets historical receipts / recorded generations
/// or a new native admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionMode {
    Historical,
    NewAdmission,
}

/// Single cutover switch for default module decoding (`Header::read`,
/// `Module::parse`, `assemble`, `named`). Flip to `AdmissionMode::NewAdmission`
/// at cutover to refuse retired byte 0 on new admissions while keeping
/// `Header::read_historical` / `Module::parse_historical` / `named_historical`
/// open for independent historical receipt decoding.
pub const DEFAULT_ADMISSION_MODE: AdmissionMode = AdmissionMode::Historical;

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
    pub density: Density,
}

impl Header {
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
