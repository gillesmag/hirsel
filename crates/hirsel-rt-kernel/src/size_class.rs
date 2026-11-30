//! Physical size classes for charged task-heap blocks.
use crate::{
    block::own_prefix,
    heap::{MIN_PAGE_BYTES, SLAB},
    limit::LimitRecord,
};
use hirsel_core_layout::abi_layout;

const PAYER_BYTES: usize = size_of::<*mut LimitRecord>();
const _: () = assert!(
    own_prefix(abi_layout::NATIVE_GRAPH) + PAYER_BYTES <= i8::MAX as usize
        && own_prefix(abi_layout::NATIVE_RESOURCE) + PAYER_BYTES <= i8::MAX as usize
        && own_prefix(abi_layout::NATIVE_SPLIT_BYTES) + PAYER_BYTES <= i8::MAX as usize
);

// A 1 KiB guest sequence and its ownership/payer prefix share one slot.
const KIB_PAYLOAD_SLOT: usize = 1088;
pub const SLAB_BINS: usize = size_bin(SLAB / 2) as usize + 1;
// The most native pages a slab spans.
const _: () = assert!(SLAB / MIN_PAGE_BYTES <= u16::BITS as usize);

const fn size_bin(stride: usize) -> u8 {
    if stride <= 64 {
        return (stride / 8 - 1) as u8;
    }
    // Four classes per doubling above 64 bytes. Subtract one so the
    // power-of-two endpoint belongs to the preceding group.
    let group = (stride - 1).ilog2();
    let lane = ((stride - 1) >> (group - 2)) & 3;
    (8 + (group as usize - 6) * 4 + lane + (stride > KIB_PAYLOAD_SLOT) as usize) as u8
}

// Like Go's size_to_class8 and mimalloc's direct pages, word-aligned blocks
// up to DIRECT_WORDS words take their stride and bin from a table.
const DIRECT_WORDS: usize = KIB_PAYLOAD_SLOT / 8;

// The 1088-byte lane is usable at alignments through 64. Above it the
// ordinary four lanes per doubling keep each slot aligned to its payload.
const fn class_stride(bytes: usize, align: usize) -> Option<usize> {
    if bytes > 1024 && bytes <= KIB_PAYLOAD_SLOT && align <= 64 {
        return Some(KIB_PAYLOAD_SLOT);
    }
    let rounded = if bytes <= 64 {
        Some(64)
    } else {
        bytes.checked_next_power_of_two()
    };
    let Some(rounded) = rounded else { return None };
    let grain = rounded / 8;
    let unit = if grain > align { grain } else { align };
    round_up(bytes, unit)
}

const DIRECT: [(u16, u8); DIRECT_WORDS + 1] = {
    let mut table = [(0, 0); DIRECT_WORDS + 1];
    let mut words = 1;
    while words <= DIRECT_WORDS {
        let stride = class_stride(words * 8, 8).unwrap();
        table[words] = (stride as u16, size_bin(stride));
        words += 1;
    }
    table
};

// Direct classes are below the smallest native page and fit a slab.
const _: () = assert!(
    DIRECT[DIRECT_WORDS].0 as usize <= MIN_PAGE_BYTES
        && (DIRECT[DIRECT_WORDS].1 as usize) < SLAB_BINS
);

#[derive(Clone, Copy)]
pub struct Class {
    pub stride: usize,
    pub align: usize,
    pub kind: u8,
    pub bin: u8,
    pub growable: bool,
    pub slab: bool,
    /// Negative displacement to a slab slot's payer word.
    pub payer_offset: i8,
}
impl Class {
    pub fn for_block(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        if let Some(class) = Self::direct(bytes, align, kind, growable) {
            return Some(class);
        }
        let small = Self::rounded(bytes, align, kind, growable, true)?;
        if small.stride <= SLAB / 2 {
            Some(small)
        } else {
            Self::dedicated(bytes, align, kind, growable)
        }
    }

    pub fn dedicated(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        Self::rounded(bytes, align, kind, growable, false)
    }

    #[inline(never)]
    fn rounded(bytes: usize, align: usize, kind: u8, growable: bool, slab: bool) -> Option<Self> {
        let align = align.max(8);
        let payer_offset = if slab { Self::payer_offset(kind) } else { 0 };
        let prefix = own_prefix(kind) + if slab { PAYER_BYTES } else { 0 };
        let offset = round_up(prefix, align)?;
        let bytes = bytes.max(1).checked_add(offset)?;
        let stride = class_stride(bytes, align)?;
        Some(Self {
            stride,
            align,
            kind,
            bin: size_bin(stride),
            growable,
            slab,
            payer_offset,
        })
    }
    /// A word-aligned class from the table. Every ownership prefix is a
    /// whole number of words.
    #[inline(always)]
    pub fn direct(bytes: usize, align: usize, kind: u8, growable: bool) -> Option<Self> {
        if align > 8 || bytes > DIRECT_WORDS * 8 {
            return None;
        }
        let prefix = own_prefix(kind) + PAYER_BYTES;
        // The size guard above bounds this addition by the direct table
        // range plus the fixed prefix and one word of rounding.
        let words = (bytes.max(1) + prefix + 7) >> 3;
        let &(stride, bin) = DIRECT.get(words)?;
        Some(Self {
            stride: usize::from(stride),
            align: 8,
            kind,
            bin,
            growable,
            slab: true,
            payer_offset: -(prefix as i8),
        })
    }

    #[inline(always)]
    const fn payer_offset(kind: u8) -> i8 {
        -((own_prefix(kind) + PAYER_BYTES) as i8)
    }

    pub fn offset(self) -> usize {
        (own_prefix(self.kind) + if self.slab { PAYER_BYTES } else { 0 })
            .next_multiple_of(self.align)
    }
    pub fn fits_slab(self) -> bool {
        self.slab
    }
}

#[inline(always)]
const fn round_up(bytes: usize, unit: usize) -> Option<usize> {
    match bytes.checked_add(unit - 1) {
        Some(padded) => Some(padded & !(unit - 1)),
        None => None,
    }
}
