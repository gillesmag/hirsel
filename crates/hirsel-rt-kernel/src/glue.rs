//! FAIL-17: the glue worklist (`hirsel-core-ir` crate docs, "Glue worklist").
//!
//! The equality, ordering and hash glue of a recursive type keeps each place it
//! has to come back to as one four-word entry here, never as a frame, so it uses
//! constant stack on a value of any depth. The worklist is engine bookkeeping:
//! it admits nothing and never fails; the host refusing to grow it is the run
//! stop `HostMemory`.
use crate::Context;

/// One typed worklist frame pushed by `rt.glue_push` and verified on `rt.glue_pop`
/// against `abi_closure(frame).hash` (item 30).
#[derive(Clone, Copy)]
pub(crate) struct GlueEntry {
    pub(crate) hash: [u64; 4],
    pub(crate) size: u32,
    pub(crate) bytes: [u8; 32],
}

/// The worklist depth: the mark a walk truncates back to.
///
/// # Safety
/// `context` is the running task's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_glue_mark(context: *mut Context) -> u64 {
    // SAFETY: the engine supplies the exclusively running task's context.
    unsafe { (*context).glue.len() as u64 }
}

/// Push `size` bytes (at most 32) from `src`, tagged with `frame`'s ABI closure hash.
///
/// # Safety
/// `context` is the running task's context, and `src` is readable for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_glue_push(
    context: *mut Context,
    src: *const u8,
    size: u32,
    h0: u64,
    h1: u64,
    h2: u64,
    h3: u64,
) {
    if size > 32 {
        crate::run_stop::stop_static(b"Code");
    }
    // SAFETY: the engine supplies the exclusively running task's context.
    let glue = unsafe { &mut (*context).glue };
    if glue.len() == glue.capacity() && glue.try_reserve(glue.len().max(64)).is_err() {
        crate::run_stop::stop_static(b"HostMemory");
    }
    let mut bytes = [0u8; 32];
    if size != 0 {
        // SAFETY: `src` points to `size <= 32` readable bytes.
        unsafe { std::ptr::copy_nonoverlapping(src, bytes.as_mut_ptr(), size as usize) };
    }
    glue.push(GlueEntry {
        hash: [h0, h1, h2, h3],
        size,
        bytes,
    });
}

/// Pop the top entry above `mark` into `dst` if its ABI closure hash and size match.
/// Returns `true` when popped, `false` when at `mark`. Mismatch stops with `Code`
/// without writing `dst`.
///
/// # Safety
/// `context` is the running task's context, and `dst` is writable for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_glue_pop(
    context: *mut Context,
    mark: u64,
    dst: *mut u8,
    size: u32,
    h0: u64,
    h1: u64,
    h2: u64,
    h3: u64,
) -> bool {
    // SAFETY: the engine supplies the exclusively running task's context.
    let glue = unsafe { &mut (*context).glue };
    if glue.len() as u64 <= mark {
        return false;
    }
    let Some(entry) = glue.pop() else {
        return false;
    };
    if size > 32 || entry.size != size || entry.hash != [h0, h1, h2, h3] {
        crate::run_stop::stop_static(b"Code");
    }
    if size != 0 {
        // SAFETY: `dst` points to `size <= 32` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(entry.bytes.as_ptr(), dst, size as usize) };
    }
    true
}

/// Truncate the worklist to `mark`.
///
/// # Safety
/// `context` is the running task's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_glue_cut(context: *mut Context, mark: u64) {
    // SAFETY: the engine supplies the exclusively running task's context.
    let glue = unsafe { &mut (*context).glue };
    glue.truncate(mark as usize);
}
