use super::{Argument, canonical_f32, canonical_f64};
use hirsel_core_layout::abi_layout as abi;
use std::ops::Range;

// The argument tag and, for a loan, the element's scalar tag.
pub(super) type ArgumentType = [u8; 2];

pub(super) fn is_loan(ty: u8) -> bool {
    matches!(ty, abi::CONTAINED_ARG_VIEW | abi::CONTAINED_ARG_MUT)
}

#[expect(clippy::unreachable, reason = "a loan has a scalar element")]
fn width(element: u8) -> u64 {
    match element {
        abi::CONTAINED_ARG_U8 | abi::CONTAINED_ARG_I8 => 1,
        abi::CONTAINED_ARG_U16 | abi::CONTAINED_ARG_I16 => 2,
        abi::CONTAINED_ARG_U32 | abi::CONTAINED_ARG_I32 | abi::CONTAINED_ARG_F32 => 4,
        abi::CONTAINED_ARG_I64 | abi::CONTAINED_ARG_F64 => 8,
        _ => unreachable!("a loan has a scalar element"),
    }
}

pub(super) fn loan_bytes(element: u8, len: u64) -> u64 {
    len * width(element)
}

pub(super) fn round8(len: u64) -> u64 {
    len.div_ceil(8) * 8
}

pub(super) struct LoanLayout {
    pub(super) total: u64,
    pub(super) steps: u64,
    /// The last loan's offset must fit a Wasm address even when that loan is empty.
    pub(super) last_offset: Option<u64>,
}

impl LoanLayout {
    /// # Safety
    /// The argument words have one row per type, with both words initialized
    /// for each loan. The checked type byte gives a nonzero loan width.
    pub(super) unsafe fn new(types: &[ArgumentType], arguments: *const Argument) -> Option<Self> {
        const MAX_BYTES: u64 = (1 << 32) - 8;
        let mut layout = Self {
            total: 0,
            steps: 0,
            last_offset: None,
        };
        for (i, &[ty, element]) in types.iter().enumerate() {
            if is_loan(ty) {
                // SAFETY: the loan row is initialized.
                let len = unsafe { (*arguments.add(i))[1] };
                // The limit and each preceding slot are multiples of eight.
                if len > (MAX_BYTES - layout.total) / width(element) {
                    return None;
                }
                let bytes = loan_bytes(element, len);
                layout.last_offset = Some(layout.total);
                layout.total += round8(bytes);
                // FFI-13 charges per 16 KiB copied in and again per exclusive copy-back.
                let copies = if ty == abi::CONTAINED_ARG_MUT { 2 } else { 1 };
                layout.steps += bytes.div_ceil(16 << 10) * copies;
            }
        }
        Some(layout)
    }
}

/// # Safety
/// The argument words and types match a checked layout and stay live for the iteration.
unsafe fn ranges(
    area: u32,
    types: &[ArgumentType],
    arguments: *const Argument,
) -> impl Iterator<Item = (ArgumentType, u64, Range<usize>)> + '_ {
    let mut at = area as usize;
    types
        .iter()
        .enumerate()
        .filter_map(move |(i, &[ty, element])| {
            if !is_loan(ty) {
                return None;
            }
            // SAFETY: a loan has an initialized pointer and element count.
            let [pointer, len] = unsafe { *arguments.add(i) };
            let bytes = loan_bytes(element, len);
            let range = at..at + bytes as usize;
            at += round8(bytes) as usize;
            Some(([ty, element], pointer, range))
        })
}

/// # Safety
/// The checked layout fits in memory and each Hirsel loan is live and initialized.
pub(super) unsafe fn copy_in(
    memory: &mut [u8],
    area: u32,
    types: &[ArgumentType],
    arguments: *const Argument,
) {
    for (_, pointer, range) in unsafe { ranges(area, types, arguments) } {
        if !range.is_empty() {
            // SAFETY: the pinned loan is initialized and disjoint from Wasm memory.
            let bytes = unsafe { std::slice::from_raw_parts(pointer as *const u8, range.len()) };
            memory[range].copy_from_slice(bytes);
        }
    }
}

/// # Safety
/// As for copy-in, with exclusive loans still writable.
#[expect(clippy::unwrap_used, reason = "chunks_exact yields whole chunks")]
pub(super) unsafe fn copy_back(
    memory: &[u8],
    area: u32,
    types: &[ArgumentType],
    arguments: *const Argument,
) {
    for ([ty, element], pointer, range) in unsafe { ranges(area, types, arguments) } {
        if ty != abi::CONTAINED_ARG_MUT || range.is_empty() {
            continue;
        }
        let source = &memory[range];
        // SAFETY: this loan is exclusive, pinned and disjoint from Wasm memory.
        let target = unsafe { std::slice::from_raw_parts_mut(pointer as *mut u8, source.len()) };
        match element {
            abi::CONTAINED_ARG_F32 => {
                for (src, dst) in source.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
                    let bits = u32::from_le_bytes(src.try_into().unwrap());
                    dst.copy_from_slice(&canonical_f32(bits).to_le_bytes());
                }
            }
            abi::CONTAINED_ARG_F64 => {
                for (src, dst) in source.chunks_exact(8).zip(target.chunks_exact_mut(8)) {
                    let bits = u64::from_le_bytes(src.try_into().unwrap());
                    dst.copy_from_slice(&canonical_f64(bits).to_le_bytes());
                }
            }
            _ => target.copy_from_slice(source),
        }
    }
}
