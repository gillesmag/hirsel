use super::{Cell, cell, files, live, lock};
use hirsel_core_layout::charge::PROVIDE_CELL;
use hirsel_core_net::random_stream::RandomStream;
use hirsel_rt_host::provider::TAPE_BOUNDS;
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome, Provider},
};
use std::{slice, sync::Mutex};

/// Fill `out` from a virtual Random designated with `handle`; a withdrawn
/// cell (MEM-24) fails as an exhausted tape does, with `Bounds`.
/// # Safety
/// This provider is a run-pinned virtual Random cell.
#[unsafe(export_name = "hirsel_rt_port_fill_random")]
#[expect(clippy::unreachable, reason = "a Random cell")]
unsafe fn fill_virtual(provider: &Provider, handle: u64, out: &mut [u8]) -> Result<(), ()> {
    let Cell::Random(random) = (unsafe { cell(provider.state) }) else {
        unreachable!("a Random cell");
    };
    let mut random = lock(random);
    (live(provider.state, handle) && random.fill(out))
        .then_some(())
        .ok_or(())
}

/// # Safety
/// A running context and a pinned, initialized Bytes carrier consumed by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_random_tape(
    context: *mut Context,
    source: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded; no carrier pointer escapes the call.
    let (files, bytes) = unsafe { (files(context), hirsel_rt_host::tls::bytes(&*source)) };
    let charge = PROVIDE_CELL + bytes.len() as u64;
    // SAFETY: the running context has a current payer.
    match unsafe {
        super::Cells::add(
            files.registry.run_grants(),
            context,
            || Cell::Random(Mutex::new(RandomStream::tape(bytes.to_vec()))),
            charge,
        )
    } {
        Ok((_, (provider, generation))) => Outcome {
            value: files.registry.grant(provider, generation),
            ..Outcome::default()
        },
        Err(mut refused) => {
            refused.value = charge;
            refused.error.tag = 1;
            refused
        }
    }
}

/// Bind a deterministic `SimRandom` for a test entry parameter at `param_ordinal`.
/// Seeded from `H("hirsel.test-sim-rand.v1", [seed_le, param_ordinal_le])` where
/// `seed` is read from `HIRSEL_TEST_SIM_SEED` (0 when unset).
/// # Safety
/// Context is running inside the entry trampoline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_sim_random(
    context: *mut Context,
    param_ordinal: u64,
) -> u64 {
    let seed = std::env::var(hirsel_core_net::TEST_SIM_SEED)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let digest = hirsel_core_ids::ContentHash::of_parts(
        "hirsel.test-sim-rand.v1",
        [&seed.to_le_bytes()[..], &param_ordinal.to_le_bytes()[..]],
    );
    let stream_seed = u64::from_le_bytes([
        digest.0[0],
        digest.0[1],
        digest.0[2],
        digest.0[3],
        digest.0[4],
        digest.0[5],
        digest.0[6],
        digest.0[7],
    ]);
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    let (cells, provider) = super::Cells::add_entry(files.registry.run_grants(), || {
        Cell::Random(Mutex::new(RandomStream::Seeded(stream_seed)))
    });
    cells.designate(files, provider, None).value
}

/// # Safety
/// The request pins exclusive writable storage for the buffer's spare.
pub(super) unsafe fn draw_request(random: &mut RandomStream, buffer: &mut Buffer) -> Outcome {
    let spare = buffer.capacity.saturating_sub(buffer.len);
    if spare == 0 {
        return Outcome::default();
    }
    // SAFETY: spare lies within the caller's exclusive writable storage.
    let out = unsafe { slice::from_raw_parts_mut(buffer.data.add(buffer.len).cast(), spare) };
    if random.draw(out) {
        buffer.len += spare;
        Outcome {
            written: spare as u64,
            ..Outcome::default()
        }
    } else {
        Outcome {
            error: IoError {
                tag: TAPE_BOUNDS,
                code: 0,
            },
            ..Outcome::default()
        }
    }
}
