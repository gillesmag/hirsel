#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use hirsel_core_net::argon2id::{self, Error, Plan};
use hirsel_rt_kernel::{Context, provider::Buffer, run_stop, unit::ledger::charge::Held, units};
use std::mem::MaybeUninit;

#[repr(C)]
#[derive(Default)]
pub struct Argon2Outcome {
    requested: u64,
    available: u64,
    error: u8,
    status: u8,
}

impl Argon2Outcome {
    fn params() -> Self {
        Self {
            error: 1,
            ..Self::default()
        }
    }

    fn capacity(requested: u64, available: u64) -> Self {
        Self {
            requested,
            available,
            error: 2,
            status: 0,
        }
    }
}

/// Append a tag in the caller's spare capacity.
///
/// # Safety
/// Context is the exclusively running task's context. The four input ranges
/// contain initialized, immutable bytes for the call, including at step slice
/// boundaries. An empty range may have a null pointer. The exclusive output
/// carrier and its writable spare are valid and disjoint from the inputs.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_argon2id(
    context: *mut Context,
    password: *const u8,
    password_len: u64,
    salt: *const u8,
    salt_len: u64,
    key: *const u8,
    key_len: u64,
    data: *const u8,
    data_len: u64,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    len: u64,
    out: *mut Buffer,
    site: u64,
) -> Argon2Outcome {
    if !argon2id::valid_input_lengths([password_len, salt_len, key_len, data_len]) {
        return Argon2Outcome::params();
    }
    let Ok(plan) = Plan::new(memory_kib, passes, lanes, len) else {
        return Argon2Outcome::params();
    };
    // SAFETY: FORM lends an exclusive live Bytes header throughout the call.
    let out = unsafe { &mut *out };
    let spare = out.capacity.saturating_sub(out.len) as u64;
    if len > spare {
        return Argon2Outcome::capacity(len, spare);
    }
    // SAFETY: the executing task owns context and this call's source site.
    if !unsafe { hirsel_rt_kernel::steps::take_many(context, plan.steps(), site) } {
        return Argon2Outcome {
            status: 1,
            ..Argon2Outcome::default()
        };
    }
    // SAFETY: the current task still owns context after the step checkpoint.
    let charge = match Held::admit(unsafe { &*context }, plan.memory_bytes()) {
        Ok(charge) => charge,
        Err(c) => return Argon2Outcome::capacity(c.requested, c.available),
    };
    let range = |ptr, len| {
        if len == 0 {
            &[]
        } else {
            // SAFETY: nonempty input ranges are valid and read-only for the call.
            unsafe { std::slice::from_raw_parts(ptr, len as usize) }
        }
    };
    let len = len as usize;
    // SAFETY: the proved spare is exclusive, possibly uninitialized storage.
    let tag = unsafe {
        std::slice::from_raw_parts_mut(out.data.add(out.len).cast::<MaybeUninit<u8>>(), len)
    };
    let inputs = [
        range(password, password_len),
        range(salt, salt_len),
        range(key, key_len),
        range(data, data_len),
    ];
    let result = units::off_slot_charged(charge, move || {
        tag.fill(MaybeUninit::new(0));
        // SAFETY: the helper just initialized every byte of the exclusive spare.
        let tag = unsafe { std::slice::from_raw_parts_mut(tag.as_mut_ptr().cast(), len) };
        let [password, salt, key, data] = inputs;
        plan.hash(password, salt, key, data, tag)
    });
    let result = match result {
        Ok(Some(result)) => result,
        Ok(None) => run_stop::leave_on_ended(),
        Err(stop) => run_stop::raise(stop),
    };
    match result {
        Ok(()) => {
            out.len += len;
            Argon2Outcome::default()
        }
        Err(Error::Params) => Argon2Outcome::params(),
        Err(Error::HostMemory) => hirsel_rt_kernel::run_stop::stop_static(b"HostMemory"),
    }
}
