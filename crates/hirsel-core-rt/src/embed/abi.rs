//! C ABI for the embedded Frame Pipe.
use super::{
    account::PipeAccount,
    current_program,
    dial::Transport,
    inputs::{InputRows, StartError},
    launch::LaunchedPlace,
    pipe::End,
    registry::{self, Generation},
};
use hirsel_core_ids::embed::{ABI_VERSION, manifest_fingerprint};
use std::{
    mem::size_of,
    ptr,
    sync::{Arc, Mutex},
};
pub type HirselStatus = i32;
pub const HIRSEL_OK: HirselStatus = 0;
pub const HIRSEL_ABI_MISMATCH: HirselStatus = 1;
pub const HIRSEL_REFUSED: HirselStatus = 2;
pub const HIRSEL_STOPPED: HirselStatus = 3;
pub const HIRSEL_ALREADY_RUNNING: HirselStatus = 4;
pub const HIRSEL_AGAIN: HirselStatus = 5;
pub const HIRSEL_TOO_SMALL: HirselStatus = 6;
pub const HIRSEL_TOO_LARGE: HirselStatus = 7;
pub const HIRSEL_ENDED: HirselStatus = 8;
pub const HIRSEL_TIMEOUT: HirselStatus = 9;
pub const HIRSEL_FULL: HirselStatus = 10;
pub const HIRSEL_HOST_MEMORY: HirselStatus = 11;
pub const HIRSEL_END_STOPPED: u32 = 0;
pub const HIRSEL_END_PLACE_FAILED: u32 = 2;
pub const HIRSEL_END_RUN_STOP: u32 = 3;
pub const HIRSEL_END_HANGUP: u32 = 4;
pub const HIRSEL_END_REFUSED: u32 = 5;
pub const HIRSEL_END_PEER: u32 = 6;
pub const HIRSEL_END_PROTOCOL: u32 = 7;
pub const HIRSEL_READY_OPEN: u32 = 8;
pub const HIRSEL_READY_RECV: u32 = 1;
pub const HIRSEL_READY_SEND: u32 = 2;
pub const HIRSEL_READY_END: u32 = 4;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HirselRuntime {
    pub generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HirselSession {
    pub generation: u64,
    pub session: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HirselBytes {
    pub ptr: *const u8,
    pub len: usize,
}

impl Default for HirselBytes {
    fn default() -> Self {
        Self {
            ptr: ptr::null(),
            len: 0,
        }
    }
}

impl HirselBytes {
    pub fn from_slice(s: &[u8]) -> Self {
        Self {
            ptr: if s.is_empty() {
                ptr::null()
            } else {
                s.as_ptr()
            },
            len: s.len(),
        }
    }

    /// Validate `ptr` / `len` (`ptr` may be NULL only if `len == 0`).
    ///
    /// # Safety
    /// If `len > 0`, `ptr` must point to `len` readable bytes.
    pub unsafe fn as_slice<'a>(self) -> Result<&'a [u8], HirselStatus> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.ptr.is_null() || self.len > isize::MAX as usize {
            return Err(HIRSEL_ABI_MISMATCH);
        }
        // SAFETY: caller guarantees `ptr` is readable for `len` bytes when non-null.
        Ok(unsafe { std::slice::from_raw_parts(self.ptr, self.len) })
    }
}

#[repr(C)]
pub struct HirselBuffer {
    pub ptr: *mut u8,
    pub cap: usize,
    pub len: usize,
}

pub(super) struct Output<'a>(&'a mut HirselBuffer);
impl Output<'_> {
    // SAFETY: callers provide writable, disjoint output storage.
    unsafe fn from_ptr<'a>(ptr: *mut HirselBuffer) -> Option<Output<'a>> {
        let buf = unsafe { ptr.as_mut()? };
        buf.len = 0;
        (buf.cap == 0 || !buf.ptr.is_null()).then_some(Output(buf))
    }

    pub fn write(&mut self, parts: &[&[u8]], status: HirselStatus) -> HirselStatus {
        self.0.len = parts.iter().map(|p| p.len()).sum();
        if self.0.len > self.0.cap {
            return HIRSEL_TOO_SMALL;
        }
        let mut offset = 0;
        for part in parts.iter().filter(|p| !p.is_empty()) {
            // SAFETY: the total length fits the caller's writable buffer.
            unsafe {
                ptr::copy_nonoverlapping(part.as_ptr(), self.0.ptr.add(offset), part.len());
            }
            offset += part.len();
        }
        status
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HirselEmbedConfig {
    pub size: u32,
    pub abi: u32,
    pub manifest_fp: HirselBytes,
    pub digest: HirselBytes,
    pub n_place: u64,
    pub client_bytes: u64,
    pub start_timeout_ms: u32,
    pub grants: HirselBytes,
    pub dir_bases: HirselBytes,
    pub store_dir: HirselBytes,
    pub exec_helper: HirselBytes,
    pub inputs: *const super::inputs::HirselEmbedInputs,
}

/// Guard-page safe read of a `size`-prefixed C struct:
/// 1. Rejects NULL.
/// 2. Reads ONLY the leading `uint32_t size` (4 bytes) first.
/// 3. If `size < size_of::<T>()`, returns `Err(HIRSEL_ABI_MISMATCH)` without
///    reading a single byte past `size`.
/// 4. If `size > size_of::<T>()`, verifies every byte in `size_of::<T>()..size` is 0.
/// 5. Copies `T` out.
pub(super) unsafe fn read_sized_struct<T: Copy>(ptr: *const T) -> Result<T, HirselStatus> {
    if ptr.is_null() || !ptr.is_aligned() {
        return Err(HIRSEL_ABI_MISMATCH);
    }
    // SAFETY: caller's struct begins with `uint32_t size`.
    let size = unsafe { ptr.cast::<u32>().read() } as usize;
    let min_size = size_of::<T>();
    if size < min_size || ptr.addr().checked_add(size).is_none() {
        return Err(HIRSEL_ABI_MISMATCH);
    }
    if size > min_size {
        // SAFETY: caller states `size` bytes are readable.
        let tail =
            unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(min_size), size - min_size) };
        if tail.iter().any(|&b| b != 0) {
            return Err(HIRSEL_ABI_MISMATCH);
        }
    }
    // SAFETY: `size >= size_of::<T>()`, so reading `T` stays within `0..size`.
    Ok(unsafe { ptr.read() })
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_embed_v4_manifest() -> HirselBytes {
    match current_program() {
        Some(prog) => HirselBytes::from_slice(prog.manifest),
        None => HirselBytes::default(),
    }
}

/// # Safety
/// `config` and `out` follow the `hirsel_embed.h` ABI v4 contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_start(
    config: *const HirselEmbedConfig,
    out: *mut HirselRuntime,
    reason: *mut HirselBuffer,
) -> HirselStatus {
    // SAFETY: forwards the C ABI's caller requirements.
    unsafe { start(config, out, reason, current_program(), None) }
}

/// # Safety
/// `config` and `out` follow the C ABI. The remaining arguments refer to
/// immutable tables and code emitted together in one native Hirsel archive.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_archive_start(
    config: *const HirselEmbedConfig,
    out: *mut HirselRuntime,
    reason: *mut HirselBuffer,
    manifest: *const u8,
    manifest_len: usize,
    target: *const u8,
    target_len: usize,
    root_limit: u64,
    parameters: *const hirsel_rt_kernel::entry::Requirement,
    parameters_len: usize,
    names: *const hirsel_rt_kernel::process::View,
    revision: *const [u8; 32],
    place: u64,
    foreign_waits: u64,
    foreign_pins: *const u8,
    foreign_pins_len: usize,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    ops: *const super::EmbedGrantOps,
) -> HirselStatus {
    // SAFETY: the emitter supplies these immutable static tables.
    unsafe {
        #[expect(
            clippy::disallowed_methods,
            reason = "target is the compiler-emitted target name, UTF-8 by construction"
        )]
        let program = super::EmbedProgram {
            manifest: std::slice::from_raw_parts(manifest, manifest_len),
            target: std::str::from_utf8_unchecked(std::slice::from_raw_parts(target, target_len)),
            root_limit,
            parameters: std::slice::from_raw_parts(parameters, parameters_len),
            parameter_names: &[],
            revision: Some(*revision),
            place: place != 0,
            foreign_waits: foreign_waits != 0,
            foreign_pins: if foreign_pins_len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(foreign_pins, foreign_pins_len)
            },
            sources,
            entry,
            probe_dir: None,
            ops: *ops,
        };
        let names = std::slice::from_raw_parts(names, parameters_len);
        start(config, out, reason, Some(&program), Some(names))
    }
}

#[expect(clippy::unwrap_used, reason = "a 32-byte slice converts to its array")]
unsafe fn start(
    config: *const HirselEmbedConfig,
    out: *mut HirselRuntime,
    reason: *mut HirselBuffer,
    program: Option<&super::EmbedProgram>,
    names: Option<&[hirsel_rt_kernel::process::View]>,
) -> HirselStatus {
    if out.is_null() {
        return HIRSEL_ABI_MISMATCH;
    }
    // SAFETY: `out` is non-null and writable per ABI contract.
    unsafe {
        *out = HirselRuntime { generation: 0 };
    }

    // Validate ABI v4 inputs before touching the registry.
    let Some(program) = program else {
        return HIRSEL_ABI_MISMATCH;
    };
    let Some(mut report) = (unsafe { Output::from_ptr(reason) }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    let Ok(expected) = manifest_fingerprint(program.manifest) else {
        return HIRSEL_ABI_MISMATCH;
    };
    // SAFETY: `read_sized_struct` never reads past `config.size`.
    let cfg = match unsafe { read_sized_struct(config) } {
        Ok(c) => c,
        Err(status) => return status,
    };
    if cfg.abi != ABI_VERSION || cfg.start_timeout_ms == 0 {
        return HIRSEL_ABI_MISMATCH;
    }
    // SAFETY: validated `HirselBytes` borrow host memory for this call.
    let (fp_slice, digest_slice, grants_slice, dir_bases_slice, store_dir_slice, helper_slice) = unsafe {
        let Ok(fp) = cfg.manifest_fp.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        let Ok(dig) = cfg.digest.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        let Ok(gr) = cfg.grants.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        let Ok(db) = cfg.dir_bases.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        let Ok(sd) = cfg.store_dir.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        let Ok(eh) = cfg.exec_helper.as_slice() else {
            return HIRSEL_ABI_MISMATCH;
        };
        (fp, dig, gr, db, sd, eh)
    };
    if fp_slice.len() != 32 || fp_slice != expected.as_slice() {
        return HIRSEL_ABI_MISMATCH;
    }
    let digest = match digest_slice.len() {
        0 => None,
        32 => Some(<[u8; 32]>::try_from(digest_slice).unwrap()),
        _ => return HIRSEL_ABI_MISMATCH,
    };

    // SAFETY: the caller keeps the typed input table and nested spans live through start.
    let rows = match unsafe { InputRows::read(cfg.inputs, cfg.n_place.min(program.root_limit)) } {
        Ok(rows) => rows,
        Err(StartError::Status(status)) => return status,
        Err(StartError::Refused(text)) => return report.write(&[text.as_bytes()], HIRSEL_REFUSED),
    };
    let mut linked_names = Vec::new();
    let parameter_names = match names {
        Some(names) => {
            if linked_names.try_reserve_exact(names.len()).is_err() {
                return HIRSEL_HOST_MEMORY;
            }
            for name in names {
                // SAFETY: the linked table holds immutable UTF-8 views.
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the linked table's names are compiler-emitted parameter names, UTF-8 by construction"
                )]
                let text = unsafe {
                    std::str::from_utf8_unchecked(std::slice::from_raw_parts(name.data, name.len))
                };
                linked_names.push(text);
            }
            &linked_names
        }
        None => program.parameter_names,
    };

    let Some(gen_id) = registry::reserve_start() else {
        return HIRSEL_ALREADY_RUNNING;
    };

    let result = (|| -> Result<_, StartError> {
        let inputs = rows.own(program, parameter_names)?;
        let (place, dialer, max_frame) = LaunchedPlace::start(
            program,
            parameter_names,
            digest,
            cfg.n_place,
            cfg.start_timeout_ms,
            grants_slice,
            dir_bases_slice,
            store_dir_slice,
            helper_slice,
            inputs,
        )?;
        let account = match PipeAccount::new(cfg.client_bytes, max_frame) {
            Ok(a) => a,
            Err(e) => {
                drop(dialer);
                place.force_stop_and_join();
                return Err(e.into());
            }
        };
        let transport = match Transport::spawn(dialer) {
            Ok(t) => t,
            Err(e) => {
                place.force_stop_and_join();
                return Err(format!("TransportThread({e})").into());
            }
        };
        let generation = Arc::new(Generation {
            id: gen_id,
            barrier: Arc::default(),
            account,
            max: max_frame as usize,
            transport,
            place,
            sessions: Mutex::default(),
        });
        let weak = Arc::downgrade(&generation);
        generation
            .place
            .set_spontaneous_end_hook(Box::new(move |code, reason| {
                if let Some(g) = weak.upgrade() {
                    g.ended(End {
                        cause: code,
                        code: 0,
                        reason: Some(reason.into()),
                    });
                    g.transport.shutdown_and_join();
                    g.barrier.drain();
                }
            }));
        Ok(generation)
    })();
    match result {
        Ok(generation) => {
            registry::publish(generation);
            unsafe {
                (*out).generation = gen_id;
            }
            HIRSEL_OK
        }
        Err(reason) => {
            registry::stopped();
            match reason {
                StartError::Status(status) => status,
                StartError::Refused(text) => report.write(&[text.as_bytes()], HIRSEL_REFUSED),
            }
        }
    }
}

/// The most bearer token bytes one dial carries: `std.wsock.DIAL_CREDENTIAL_MAX` less
/// the `Bearer ` scheme the Place's binding reads before it.
pub const HIRSEL_DIAL_TOKEN_MAX: usize = 4096 - BEARER.len();
const BEARER: &[u8] = b"Bearer ";

/// `token` is the session's bearer token, empty for none. The Place's binding reads it
/// as an upgrade's `Authorization: Bearer <token>` (RUNNER-SPEC "Upgrade credential").
///
/// # Safety
/// The token must be readable for the duration of this call. Output arguments must point
/// to disjoint writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_dial(
    runtime: HirselRuntime,
    token: HirselBytes,
    max: *mut u64,
    out: *mut HirselSession,
) -> HirselStatus {
    if max.is_null() || out.is_null() {
        return HIRSEL_ABI_MISMATCH;
    }
    unsafe {
        *out = HirselSession::default();
        *max = 0;
    }
    let Ok(token) = (unsafe { token.as_slice() }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    if token.len() > HIRSEL_DIAL_TOKEN_MAX {
        return HIRSEL_TOO_LARGE;
    }
    let credential = if token.is_empty() {
        Vec::new()
    } else {
        [BEARER, token].concat()
    };
    let Some((g, _guard)) = registry::admit(runtime.generation) else {
        return HIRSEL_STOPPED;
    };
    match g.dial(credential) {
        Ok(id) => {
            unsafe {
                *out = HirselSession {
                    generation: g.id,
                    session: id,
                };
                *max = g.max as u64;
            }
            HIRSEL_OK
        }
        Err(status) => status,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_embed_v4_hangup(session: HirselSession) -> HirselStatus {
    let Some((g, _guard)) = registry::admit(session.generation) else {
        return HIRSEL_STOPPED;
    };
    g.hangup(session.session)
}

/// # Safety
/// The frame must be readable for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_send(
    session: HirselSession,
    frame: HirselBytes,
) -> HirselStatus {
    let Ok(bytes) = (unsafe { frame.as_slice() }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    let Some((g, _guard)) = registry::admit(session.generation) else {
        return HIRSEL_STOPPED;
    };
    let Some(pipe) = g.pipe(session.session) else {
        return HIRSEL_STOPPED;
    };
    pipe.send(session.session, &g.transport, bytes)
}

/// # Safety
/// The buffer must name writable caller-owned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_recv(
    session: HirselSession,
    frame: *mut HirselBuffer,
) -> HirselStatus {
    let Some(mut out) = (unsafe { Output::from_ptr(frame) }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    let Some((g, _guard)) = registry::admit(session.generation) else {
        return HIRSEL_STOPPED;
    };
    let Some(pipe) = g.pipe(session.session) else {
        return HIRSEL_STOPPED;
    };
    pipe.recv(session.session, &g.transport, &mut out)
}

/// # Safety
/// The output sequence and readiness flags must be disjoint and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_wait(
    session: HirselSession,
    interests: u32,
    after: u64,
    ms: u32,
    seq: *mut u64,
    ready: *mut u32,
) -> HirselStatus {
    if seq.is_null()
        || ready.is_null()
        || interests
            & !(HIRSEL_READY_RECV | HIRSEL_READY_SEND | HIRSEL_READY_END | HIRSEL_READY_OPEN)
            != 0
    {
        return HIRSEL_ABI_MISMATCH;
    }
    unsafe {
        *seq = 0;
        *ready = 0;
    }
    let pipe = {
        let Some((g, _guard)) = registry::admit(session.generation) else {
            return HIRSEL_STOPPED;
        };
        let Some(pipe) = g.pipe(session.session) else {
            return HIRSEL_STOPPED;
        };
        pipe
    };
    let (status, sequence, flags) = pipe.wait(after, interests, ms);
    unsafe {
        *seq = sequence;
        *ready = flags;
    }
    status
}

/// # Safety
/// The buffer must name writable caller-owned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_v4_stop(
    runtime: HirselRuntime,
    end: *mut HirselBuffer,
) -> HirselStatus {
    let Some(mut out) = (unsafe { Output::from_ptr(end) }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    registry::stop(runtime.generation, &mut out)
}
