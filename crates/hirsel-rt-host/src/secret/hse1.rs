//! `hse1` (docs/spec/core-crypto.md "HSE1 sealed objects"): an object opened for a
//! `store_restore` key, one chunk at a time in the caller's buffer. The key is read only
//! inside each issue, so a replay holds no payload key and takes each answer, and each
//! chunk's plaintext, from its recording.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{
    key::{KEY_DENIED, KEY_INVALID, KEY_TAMPERED, key_capacity, key_error, key_failure},
    *,
};
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::{
    hse1::{self, Digest, Fields, OpenGrant, Opener, Opening},
    key_wrap::KeyFailure,
};

/// Tape modes of MEDIA_CAPTURE for HSE1 (recording.md).
pub const HSE1_RECIPIENT: u8 = 29;
pub const HSE1_OPEN: u8 = 30;
pub const HSE1_OPEN_CHUNK: u8 = 31;
pub(crate) const CLOSE_HSE1: u8 = u8::MAX - 2;

/// An `Opening`'s charge: its private chunk of 65,536 bytes and its state.
const OPENING_CHARGE: u64 = 66_048;
const PUBLIC_LEN: usize = 1568;

pub(crate) struct State {
    /// Absent throughout a replay.
    engine: Option<Opening>,
    /// The plaintext length the headers state.
    len: u64,
    /// A tag refusal ends the opening: every later chunk is `Tampered`.
    tampered: bool,
    _charge: Charge,
}

pub(crate) unsafe fn drop_state(handle: u64) {
    // SAFETY: an Opening's registry record removes sole ownership before cleanup.
    drop(unsafe { Box::from_raw(handle as *mut State) });
}

fn permits(key: &Secret) -> bool {
    key.policy.uses().permits(SecretUse::STORE_RESTORE)
}

/// The opener of a `store_restore` key: `Invalid` unless its bytes are a 64-byte seed.
/// Only a replaying unit holds a Secret without bytes, and its tape answers instead.
fn opener(key: &Secret) -> Result<Opener, KeyFailure> {
    let bytes = key.bytes.as_deref().map(|bytes| bytes.as_slice());
    let bytes = bytes
        .filter(|bytes| bytes.len() == 64)
        .ok_or(KeyFailure::Invalid)?;
    let mut seed = Zeroizing::new([0; 64]);
    seed.copy_from_slice(bytes);
    Opener::from_seed(&seed)
}

const RECIPIENT_REFUSALS: &[(u8, u64)] = &[(KEY_INVALID, 0)];
const OPEN_REFUSALS: &[(u8, u64)] = &[(KEY_DENIED, 0), (KEY_INVALID, 0), (KEY_TAMPERED, 0)];
const CHUNK_REFUSALS: &[(u8, u64)] = &[(KEY_DENIED, 0), (KEY_TAMPERED, 0)];

#[cfg(feature = "record")]
type Args = hirsel_tape_format::Args;
#[cfg(not(feature = "record"))]
type Args = ();

/// The tape arguments: `key`'s designation and policy, then the public inputs, hashed
/// before the issue may write over any of them.
fn arguments(mode: u8, key: Option<&Secret>, inputs: &[&[u8]], spare: usize) -> Args {
    #[cfg(feature = "record")]
    {
        let mut origin = Vec::new();
        if let Some(key) = key {
            key.origin.put(&mut origin);
            let text = key.policy.text();
            hirsel_tape_format::put_varint(&mut origin, text.len() as u64);
            origin.extend_from_slice(text.as_bytes());
        }
        let mut parts = vec![origin.as_slice()];
        parts.extend_from_slice(inputs);
        capture::arguments(mode, spare as u64, &parts)
    }
    #[cfg(not(feature = "record"))]
    {
        let _ = (mode, key, inputs, spare);
    }
}

/// Issue one HSE1 operation through MEDIA_CAPTURE: an `Ok` answers `value` with
/// `bytes` of public payload, and a refusal is one of `refusals`.
unsafe fn issue(
    context: *mut Context,
    (mode, args): (u8, Args),
    (value, bytes, refusals): (u64, usize, &'static [(u8, u64)]),
    output: &mut Buffer,
    mut live: impl FnMut(&mut Buffer) -> Outcome,
    site: u64,
) -> Outcome {
    #[cfg(feature = "record")]
    {
        let delivery = capture::Delivery::Public {
            value,
            bytes,
            refusals,
        };
        unsafe { capture::issue(context, mode, args, delivery, output, live, site) }
    }
    #[cfg(not(feature = "record"))]
    {
        let _ = (context, mode, args, value, bytes, refusals, site);
        live(output)
    }
}

fn ok(outcome: &Outcome) -> bool {
    outcome.status == 0 && outcome.error == IoError::OK
}

/// `hse1.recipient`: appends `key`'s 1,568-byte ML-KEM-1024 public key.
/// # Safety
/// Context is running, the Secret is live and `out` is pinned and exclusive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hse1_recipient(
    context: *mut Context,
    key: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        if !permits(&key) {
            return key_error(KEY_DENIED);
        }
        let out = &mut *out;
        let spare = out.capacity - out.len;
        if spare < PUBLIC_LEN {
            return key_capacity(PUBLIC_LEN, spare);
        }
        let args = arguments(HSE1_RECIPIENT, Some(&key), &[], spare);
        let answer = (PUBLIC_LEN as u64, PUBLIC_LEN, RECIPIENT_REFUSALS);
        let live = |out: &mut Buffer| match opener(&key) {
            Ok(opener) => {
                super::sign_generation::append_public(out, opener.recipient().public_bytes());
                Outcome {
                    value: PUBLIC_LEN as u64,
                    ..Outcome::default()
                }
            }
            Err(failure) => key_failure(failure),
        };
        issue(context, (HSE1_RECIPIENT, args), answer, out, live, site)
    }
}

/// `hse1.open_object`: an Opening of the object `fields` names, under the commitment it
/// ends with, from its H ‖ R ‖ MAC `headers`.
/// # Safety
/// Context is running, the Secret is live and both carriers are pinned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hse1_open(
    context: *mut Context,
    key: u64,
    fields: *const Buffer,
    headers: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        if !permits(&key) {
            return key_error(KEY_DENIED);
        }
        #[expect(
            clippy::unwrap_used,
            reason = "\"store_restore\" is a fixed policy that parses"
        )]
        let ceiling = SecretPolicy::parse("store_restore").unwrap();
        let (fields, headers) = (crate::tls::bytes(&*fields), crate::tls::bytes(&*headers));
        let Some(parsed) = Fields::parse(fields, &ceiling, true) else {
            return key_error(KEY_INVALID);
        };
        let (Ok(_), Some(writer)) = (parsed.binding.header_len(), parsed.commitment) else {
            return key_error(KEY_INVALID);
        };
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[headers.len() as u64], site)
        {
            return Outcome::CANCELLED;
        }
        let payer = (*context).current.payer();
        if let Err(refused) = payer.admit(Some(OPENING_CHARGE)) {
            return key_capacity(OPENING_CHARGE as usize, refused.available as usize);
        }
        // Dropped, and so refunded, when the open refuses.
        let charge = Charge::new(payer, OPENING_CHARGE);
        let grant = OpenGrant {
            binding: parsed.binding,
            epoch: parsed.epoch,
            writer: &writer,
            requested_uses: &ceiling,
        };
        let mut engine = None;
        let live = |_: &mut Buffer| match opener(&key)
            .and_then(|opener| Opening::begin(&grant, &opener, headers))
        {
            Ok(opened) => {
                engine = Some(opened);
                Outcome::default()
            }
            Err(failure) => key_failure(failure),
        };
        let args = arguments(HSE1_OPEN, Some(&key), &[fields, headers], 0);
        let mut none = crate::net::empty_buffer();
        let answer = (0, 0, OPEN_REFUSALS);
        let outcome = issue(context, (HSE1_OPEN, args), answer, &mut none, live, site);
        if !ok(&outcome) {
            return outcome;
        }
        // An accepted H states its length.
        let Some(len) = parsed.binding.stated_len(headers) else {
            return key_error(KEY_DENIED);
        };
        let state = Box::into_raw(Box::new(State {
            engine,
            len,
            tampered: false,
            _charge: charge,
        }));
        let value = (*crate::host_file::files(context)).registry.held(
            MAC_PROVIDER,
            state as u64,
            CLOSE_HSE1,
        );
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

/// `hse1.open_chunk_into`: opens sealed chunk `index` in place under `proof` and
/// answers its plaintext length. A refusal leaves `chunk` as it was.
/// # Safety
/// Context is running, the Opening is exclusively borrowed, `proof` is pinned and
/// `chunk` is pinned and exclusive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hse1_open_chunk(
    context: *mut Context,
    opening: u64,
    index: u64,
    proof: *const Buffer,
    chunk: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let state = (*crate::host_file::files(context))
            .registry
            .resolve(opening)
            .1 as *mut State;
        let state = &mut *state;
        if state.tampered {
            return key_error(KEY_TAMPERED);
        }
        let proof = crate::tls::bytes(&*proof);
        let whole = proof.len().is_multiple_of(48);
        let Some(len) = hse1::chunk_len(state.len, index).filter(|_| whole) else {
            return key_error(KEY_INVALID);
        };
        let chunk = &mut *chunk;
        if chunk.len != len + 16 {
            return key_error(KEY_DENIED);
        }
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[chunk.len as u64], site) {
            return Outcome::CANCELLED;
        }
        let digests: Vec<Digest> = proof.as_chunks::<48>().0.to_vec();
        // The plaintext is written over the sealed chunk from its start.
        let mut view = Buffer {
            data: chunk.data,
            len: 0,
            capacity: chunk.len,
        };
        let args = {
            let sealed =
                std::slice::from_raw_parts(chunk.data.cast_const().cast::<u8>(), chunk.len);
            let inputs: [&[u8]; 3] = [&index.to_le_bytes(), proof, sealed];
            arguments(HSE1_OPEN_CHUNK, None, &inputs, chunk.len)
        };
        let engine = &mut state.engine;
        let live = |view: &mut Buffer| {
            let Some(engine) = engine.as_mut() else {
                return key_error(KEY_INVALID);
            };
            // The carrier is borrowed exclusively and the args were hashed before issue.
            let bytes = std::slice::from_raw_parts_mut(view.data.cast::<u8>(), view.capacity);
            match engine.chunk_in_place(index, &digests, bytes) {
                Ok(opened) => {
                    view.len = opened;
                    Outcome {
                        value: opened as u64,
                        ..Outcome::default()
                    }
                }
                Err(failure) => key_failure(failure),
            }
        };
        let answer = (len as u64, len, CHUNK_REFUSALS);
        let mode = (HSE1_OPEN_CHUNK, args);
        let outcome = issue(context, mode, answer, &mut view, live, site);
        if ok(&outcome) {
            chunk.len = view.len;
        } else if outcome.error.tag == KEY_TAMPERED {
            state.tampered = true;
        }
        outcome
    }
}
