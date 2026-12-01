#[cfg(feature = "abort-renderer")]
use super::Memory;
use super::{Node, Part, Show};
use crate::{Encoding, PhysicalLayout, Scalar};
#[cfg(feature = "abort-renderer")]
use std::ffi::c_void;

/// Read-only renderer compiled into the freestanding compute runtime.
pub const PORTABLE_RENDERER: &str = include_str!("abort.c");

pub const DETAIL_BYTES: usize = 256;
/// A failed `assert`'s detail: its cell's payload keeps one byte for the length.
pub const ASSERT_DETAIL_BYTES: usize = DETAIL_BYTES - 1;

/// Text captured before cleaning the failed operand. The cause owns these
/// bytes in its prepaid cell.
#[derive(Clone, Copy, Debug)]
pub struct AbortDetail {
    bytes: [u8; DETAIL_BYTES],
    len: u16,
}

impl Default for AbortDetail {
    fn default() -> Self {
        Self {
            bytes: [0; DETAIL_BYTES],
            len: 0,
        }
    }
}

impl AbortDetail {
    /// Copy a display already bounded by the renderer when its cause is transferred.
    pub fn from_text(text: &str) -> Option<Self> {
        let mut detail = Self::default();
        detail
            .bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        detail.len = text.len() as u16;
        Some(detail)
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len as usize]).expect("diagnostic UTF-8")
    }
}

#[cfg(feature = "abort-renderer")]
unsafe extern "C" {
    fn hirsel_abort_render(
        bytes: *mut u8,
        program: *const u8,
        value: u64,
        context: *const c_void,
        read: unsafe extern "C" fn(*const c_void, u64, *mut u8, u32),
    ) -> u32;
    fn hirsel_assert_render(
        bytes: *mut u8,
        limit: u32,
        program: *const u8,
        left: u64,
        right: u64,
        op: u32,
        context: *const c_void,
        read: unsafe extern "C" fn(*const c_void, u64, *mut u8, u32),
    ) -> u32;
}

#[cfg(feature = "abort-renderer")]
unsafe extern "C" fn read<M: Memory>(ctx: *const c_void, at: u64, into: *mut u8, len: u32) {
    // SAFETY: the call pins M, and the renderer passes a writable slice of len bytes.
    unsafe { (&*ctx.cast::<M>()).read(at, std::slice::from_raw_parts_mut(into, len as usize)) };
}

/// Render an encoded [`Show::abort_program`] into prepaid storage.
///
/// # Safety
/// `program` must be the program for the live, valid value at `value`. All
/// addresses implied by the program and the value's carriers must be readable
/// through `memory`.
#[cfg(feature = "abort-renderer")]
pub unsafe fn render_abort<M: Memory>(
    detail: &mut AbortDetail,
    program: &[u8],
    value: u64,
    memory: &M,
) {
    // SAFETY: detail owns the output array, and the caller supplies the live operand.
    detail.len = unsafe { render_abort_into(&raw mut detail.bytes, program, value, memory) } as u16;
}

/// Render into an array that may be uninitialized. Returns the length of the
/// initialized UTF-8 prefix.
///
/// # Safety
/// The caller must own exclusive writable access to the whole output array.
/// The program and value must meet the requirements of [`render_abort`].
#[cfg(feature = "abort-renderer")]
pub unsafe fn render_abort_into<M: Memory>(
    bytes: *mut [u8; DETAIL_BYTES],
    program: &[u8],
    value: u64,
    memory: &M,
) -> usize {
    // SAFETY: the caller supplies the output array, live value and matching program.
    unsafe {
        hirsel_abort_render(
            bytes.cast(),
            program.as_ptr(),
            value,
            std::ptr::from_ref(memory).cast(),
            read::<M>,
        ) as usize
    }
}

/// Render a failed `assert(l OP r)`'s detail (PROG-3) from both operands of one
/// [`Show::operand`] program into `ASSERT_DETAIL_BYTES` of `bytes`. `op` numbers
/// `== != < <= > >=` from 0. Returns the length of the initialized UTF-8 prefix.
///
/// # Safety
/// The caller owns at least `ASSERT_DETAIL_BYTES` writable bytes at `bytes`, and
/// both operands meet the requirements of [`render_abort`] for `program`.
#[cfg(feature = "abort-renderer")]
pub unsafe fn render_assert_into<M: Memory>(
    bytes: *mut u8,
    program: &[u8],
    [left, right]: [u64; 2],
    op: u8,
    memory: &M,
) -> usize {
    // SAFETY: the caller supplies the output bytes, live operands and matching program.
    unsafe {
        hirsel_assert_render(
            bytes,
            ASSERT_DETAIL_BYTES as u32,
            program.as_ptr(),
            left,
            right,
            u32::from(op),
            std::ptr::from_ref(memory).cast(),
            read::<M>,
        ) as usize
    }
}

/// [`render_assert_into`] into a detail.
///
/// # Safety
/// As for [`render_assert_into`].
#[cfg(feature = "abort-renderer")]
pub unsafe fn render_assert<M: Memory>(
    detail: &mut AbortDetail,
    program: &[u8],
    operands: [u64; 2],
    op: u8,
    memory: &M,
) {
    // SAFETY: detail owns the output array, and the caller supplies the live operands.
    detail.len =
        unsafe { render_assert_into(detail.bytes.as_mut_ptr(), program, operands, op, memory) }
            as u16;
}

impl Show {
    /// Encode a trusted program for the portable renderer. Fixed-width index
    /// tables let it visit a case or node in constant time as it renders.
    pub fn abort_program(&self, physical: PhysicalLayout) -> Vec<u8> {
        let mut out = Vec::new();
        word(&mut out, self.root);
        word(&mut out, physical.pointer_bytes() as u32);
        wide(&mut out, self.offset);
        out.resize(16 + 4 * self.nodes.len(), 0);
        for (i, node) in self.nodes.iter().enumerate() {
            bind(&mut out, 16 + 4 * i);
            match node {
                Node::Text(value) => {
                    out.push(0);
                    text(&mut out, value);
                }
                Node::Scalar(scalar) => {
                    let format = match scalar {
                        Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 => 0,
                        Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64 => 1,
                        Scalar::Bool => 2,
                        Scalar::Char => 3,
                        Scalar::F32 | Scalar::F64 => 4,
                    };
                    out.extend_from_slice(&[1, scalar.size() as u8, format]);
                }
                Node::Str => out.push(2),
                Node::List { element, stride } => {
                    out.push(3);
                    word(&mut out, *element);
                    wide(&mut out, *stride);
                }
                Node::Array {
                    element,
                    stride,
                    count,
                } => {
                    out.push(4);
                    word(&mut out, *element);
                    wide(&mut out, *stride);
                    wide(&mut out, *count);
                }
                Node::Boxed(inner) => {
                    out.push(5);
                    word(&mut out, *inner);
                }
                Node::Located => out.push(8),
                Node::Record { name, parts } => {
                    out.push(6);
                    text(&mut out, name);
                    group(&mut out, parts);
                }
                Node::Variant { tag, cases } => {
                    let root = i as u32 == self.root;
                    out.push(7);
                    out.push(tag.map_or(0, |tag| tag.width as u8));
                    if let Some(tag) = tag {
                        wide(&mut out, tag.offset);
                        match tag.encoding {
                            Encoding::Direct => out.push(0),
                            Encoding::Niche {
                                dataful,
                                first,
                                last,
                                start,
                            } => {
                                out.push(1);
                                word(&mut out, dataful);
                                word(&mut out, first);
                                word(&mut out, last);
                                wide(&mut out, start);
                            }
                        }
                    }
                    let table = out.len();
                    out.resize(table + 4 * cases.len(), 0);
                    for (i, case) in cases.iter().enumerate() {
                        bind(&mut out, table + 4 * i);
                        text(&mut out, &case.name);
                        if root && case.name.is_empty() && case.parts.len() == 1 {
                            out.push(2);
                            word(&mut out, case.parts[0].node);
                            wide(&mut out, case.parts[0].offset);
                        } else if case.parens || !case.parts.is_empty() {
                            out.push(1);
                            group(&mut out, &case.parts);
                        } else {
                            out.push(0);
                        }
                    }
                }
            }
        }
        out
    }
}

fn bind(out: &mut [u8], at: usize) {
    let offset = u32::try_from(out.len()).expect("Show program fits in 32 bits");
    out[at..at + 4].copy_from_slice(&offset.to_le_bytes());
}

fn word(out: &mut Vec<u8>, number: u32) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn wide(out: &mut Vec<u8>, number: u64) {
    out.extend_from_slice(&number.to_le_bytes());
}

fn text(out: &mut Vec<u8>, value: &str) {
    word(
        out,
        u32::try_from(value.len()).expect("Show name fits in 32 bits"),
    );
    out.extend_from_slice(value.as_bytes());
}

fn group(out: &mut Vec<u8>, parts: &[Part]) {
    word(
        out,
        u32::try_from(parts.len()).expect("Show fields fit in 32 bits"),
    );
    for part in parts {
        word(out, part.node);
        wide(out, part.offset);
        text(out, part.label.as_deref().unwrap_or(""));
    }
}
