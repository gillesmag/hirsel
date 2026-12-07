//! `hse1` (docs/spec/core-crypto.md "HSE1 sealed objects"): an object sealed to ML-KEM-1024
//! recipients or opened for a `store_restore` key, one chunk at a time in the caller's
//! buffer. Keys are read only inside each issue, so a replay holds no payload key and takes
//! each answer, and each chunk's bytes, from its recording.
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
    hse1::{self, Fields, OpenGrant, Opener, Opening, SealGrant, Sealer},
    key_wrap::KeyFailure,
};
use hirsel_rt_kernel::cause;

/// Tape modes of MEDIA_CAPTURE for HSE1 (recording.md).
pub const HSE1_RECIPIENT: u8 = 29;
pub const HSE1_OPEN: u8 = 30;
pub const HSE1_OPEN_CHUNK: u8 = 31;
pub const HSE1_SEAL: u8 = 32;
pub const HSE1_SEAL_CHUNK: u8 = 33;
pub(crate) const CLOSE_HSE1: u8 = u8::MAX - 2;

/// An `Opening`'s charge: its private chunk of 65,536 bytes and its state.
const OPENING_CHARGE: u64 = 66_048;
/// A `Sealer`'s charge: its payload cipher and chunk state.
const SEALER_CHARGE: u64 = 512;
const PUBLIC_LEN: usize = 1568;
/// Maximum Merkle inclusion proof depth for 1,024 chunks (`ceil(log2(1024)) = 10`).
const MAX_PROOF_DIGESTS: usize = 10;

enum Kind {
    Opening {
        /// Absent throughout a replay.
        engine: Option<Opening>,
        /// The plaintext length the headers state.
        len: u64,
        /// A tag refusal ends the opening: every later chunk is `Tampered`.
        tampered: bool,
    },
    Sealer {
        /// Absent throughout a replay.
        engine: Option<Sealer>,
        /// The object's whole plaintext length.
        len: u64,
        /// The next chunk index to seal.
        next: u64,
    },
}

pub(crate) struct State {
    kind: Kind,
    _charge: Charge,
}

pub(crate) unsafe fn drop_state(handle: u64) {
    // SAFETY: an Opening or Sealer's registry record removes sole ownership before cleanup.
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
const SEAL_REFUSALS: &[(u8, u64)] = &[(KEY_INVALID, 0)];
const SEAL_CHUNK_REFUSALS: &[(u8, u64)] = &[];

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

unsafe fn hold(context: *mut Context, kind: Kind, charge: Charge) -> Outcome {
    let state = Box::into_raw(Box::new(State {
        kind,
        _charge: charge,
    }));
    // SAFETY: context is running and owns its file registry.
    let value = unsafe {
        (*crate::host_file::files(context))
            .registry
            .held(MAC_PROVIDER, state as u64, CLOSE_HSE1)
    };
    Outcome {
        value,
        ..Outcome::default()
    }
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
        hold(
            context,
            Kind::Opening {
                engine,
                len,
                tampered: false,
            },
            charge,
        )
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
        let Kind::Opening {
            engine,
            len: total,
            tampered,
        } = &mut (*state).kind
        else {
            return key_error(KEY_INVALID);
        };
        if *tampered {
            return key_error(KEY_TAMPERED);
        }
        let proof = crate::tls::bytes(&*proof);
        let whole = proof.len().is_multiple_of(48);
        let Some(len) = hse1::chunk_len(*total, index).filter(|_| whole) else {
            return key_error(KEY_INVALID);
        };
        let chunk = &mut *chunk;
        if chunk.len != len + 16 || proof.len() > MAX_PROOF_DIGESTS * 48 {
            return key_error(KEY_DENIED);
        }
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[chunk.len as u64], site) {
            return Outcome::CANCELLED;
        }
        let digests = proof.as_chunks::<48>().0;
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
        let live = |view: &mut Buffer| {
            let Some(engine) = engine.as_mut() else {
                return key_error(KEY_INVALID);
            };
            // The carrier is borrowed exclusively and the args were hashed before issue.
            let bytes = std::slice::from_raw_parts_mut(view.data.cast::<u8>(), view.capacity);
            match engine.chunk_in_place(index, digests, bytes) {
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
            *tampered = true;
        }
        outcome
    }
}

/// `hse1.seal_object`: starts a Sealer of `len` plaintext bytes for the 1,568-byte public
/// keys in `publics`, appending H ‖ R ‖ MAC to the spare of `headers`.
/// # Safety
/// Context is running, `random` is live, `fields` and `publics` are pinned, and `headers`
/// is pinned and exclusive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hse1_seal(
    context: *mut Context,
    fields: *const Buffer,
    publics: *const Buffer,
    len: u64,
    random: u64,
    headers: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        #[expect(
            clippy::unwrap_used,
            reason = "\"store_restore\" is a fixed policy that parses"
        )]
        let ceiling = SecretPolicy::parse("store_restore").unwrap();
        let (fields, publics) = (crate::tls::bytes(&*fields), crate::tls::bytes(&*publics));
        let Some(parsed) = Fields::parse(fields, &ceiling, false) else {
            return key_error(KEY_INVALID);
        };
        if hse1::chunk_len(len, 0).is_none() {
            return key_error(KEY_INVALID);
        }
        let (recipients, ids) = match hse1::parse_recipients(publics) {
            Ok(parsed) => parsed,
            Err(failure) => return key_failure(failure),
        };
        let headers_len = match parsed.binding.headers_len(recipients.len()) {
            Ok(n) => n,
            Err(failure) => return key_failure(failure),
        };
        let headers = &mut *headers;
        let spare = headers.capacity - headers.len;
        if spare < headers_len {
            return key_capacity(headers_len, spare);
        }
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[headers_len as u64], site) {
            return Outcome::CANCELLED;
        }
        let payer = (*context).current.payer();
        if let Err(refused) = payer.admit(Some(SEALER_CHARGE)) {
            return key_capacity(SEALER_CHARGE as usize, refused.available as usize);
        }
        let charge = Charge::new(payer, SEALER_CHARGE);
        let draw_len = 64 + 32 * recipients.len();
        let provider = &*crate::entry::hirsel_core_capability_provider(context, random);
        let virtual_drawn = if hirsel_rt_kernel::cell::owns(provider) {
            let mut bytes = Zeroizing::new(vec![0u8; draw_len]);
            let handle = crate::entry::hirsel_core_capability_handle(context, random);
            if crate::port::fill_virtual(provider, handle, &mut bytes).is_err() {
                drop(charge);
                hirsel_rt_kernel::causes::record(
                    &mut *context,
                    cause::Cause::new(cause::BOUNDS, site),
                );
                return Outcome::CANCELLED;
            }
            Some(bytes)
        } else {
            None
        };
        #[cfg(feature = "record")]
        let random_id = if hirsel_rt_kernel::recording::owns(provider) {
            (crate::entry::hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[cfg(not(feature = "record"))]
        let random_id = random;
        let grant = SealGrant {
            binding: parsed.binding,
            epoch: parsed.epoch,
            recipients: &ids,
        };
        let mut engine = None;
        let live = |out: &mut Buffer| {
            let host_drawn;
            let draws: &[u8] = match virtual_drawn.as_deref() {
                Some(bytes) => bytes,
                None => {
                    let mut bytes = Zeroizing::new(vec![0u8; draw_len]);
                    if let Err(failure) = hse1::fill_host_random(&mut bytes) {
                        return key_failure(failure);
                    }
                    host_drawn = bytes;
                    &host_drawn
                }
            };
            let mut encoded = Vec::with_capacity(headers_len);
            match hse1::seal_from_draws(&grant, &recipients, len, draws, &mut encoded) {
                Ok(sealer) => {
                    super::sign_generation::append_public(out, &encoded);
                    engine = Some(sealer);
                    Outcome::default()
                }
                Err(failure) => key_failure(failure),
            }
        };
        let random_kind = [u8::from(virtual_drawn.is_some())];
        let random_bytes = random_id.to_le_bytes();
        let len_bytes = len.to_le_bytes();
        let inputs: [&[u8]; 5] = [&random_kind, &random_bytes, fields, publics, &len_bytes];
        let args = arguments(HSE1_SEAL, None, &inputs, spare);
        let answer = (0, headers_len, SEAL_REFUSALS);
        let outcome = issue(context, (HSE1_SEAL, args), answer, headers, live, site);
        if !ok(&outcome) {
            return outcome;
        }
        hold(
            context,
            Kind::Sealer {
                engine,
                len,
                next: 0,
            },
            charge,
        )
    }
}

/// `hse1.seal_chunk_into`: seals the next chunk in place, appending its 16-byte tag to the
/// spare, and answers the sealed length. A refusal leaves the sealer and `chunk` as they were.
/// # Safety
/// Context is running, the Sealer is exclusively borrowed, and `chunk` is pinned and exclusive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hse1_seal_chunk(
    context: *mut Context,
    sealer: u64,
    chunk: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let state = (*crate::host_file::files(context))
            .registry
            .resolve(sealer)
            .1 as *mut State;
        let Kind::Sealer {
            engine,
            len: total,
            next,
        } = &mut (*state).kind
        else {
            return key_error(KEY_INVALID);
        };
        let Some(expected) = hse1::chunk_len(*total, *next) else {
            return key_error(KEY_INVALID);
        };
        let chunk = &mut *chunk;
        if chunk.len != expected {
            return key_error(KEY_INVALID);
        }
        let spare = chunk.capacity - chunk.len;
        if spare < 16 {
            return key_capacity(16, spare);
        }
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[expected as u64], site) {
            return Outcome::CANCELLED;
        }
        let sealed_len = expected + 16;
        // The sealed chunk and its tag replace the plaintext from its start.
        let mut view = Buffer {
            data: chunk.data,
            len: 0,
            capacity: sealed_len,
        };
        let args = {
            let plain = crate::tls::bytes(chunk);
            let next_bytes = next.to_le_bytes();
            let inputs: [&[u8]; 2] = [&next_bytes, plain];
            arguments(HSE1_SEAL_CHUNK, None, &inputs, sealed_len)
        };
        let live = |view: &mut Buffer| {
            let Some(engine) = engine.as_mut() else {
                return key_error(KEY_INVALID);
            };
            let body = if expected == 0 {
                &mut []
            } else {
                std::slice::from_raw_parts_mut(view.data, expected)
            };
            let mut tag = [0u8; 16];
            match engine.chunk(body, &mut tag) {
                Ok(()) => {
                    std::ptr::copy_nonoverlapping(tag.as_ptr(), view.data.add(expected), 16);
                    view.len = sealed_len;
                    Outcome {
                        value: sealed_len as u64,
                        ..Outcome::default()
                    }
                }
                Err(failure) => key_failure(failure),
            }
        };
        let answer = (sealed_len as u64, sealed_len, SEAL_CHUNK_REFUSALS);
        let outcome = issue(
            context,
            (HSE1_SEAL_CHUNK, args),
            answer,
            &mut view,
            live,
            site,
        );
        if ok(&outcome) {
            chunk.len = view.len;
            *next += 1;
        }
        outcome
    }
}
