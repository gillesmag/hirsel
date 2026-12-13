//! FORM data_decode. A task owns its uncommitted decode image across step
//! checkpoints and task-heap allocations, either of which can abandon a fiber.
use hirsel_data::{ErrorKind, Limits, guest::Plan, image::Image};
use hirsel_rt_kernel::data_decode::Pending;
use hirsel_rt_kernel::{Context, block, causes};
use std::{mem::ManuallyDrop, ptr::NonNull};

pub mod boundary;
#[cfg(test)]
mod boundary_tests;
pub mod witness;

use boundary::{Admit, Call, Component, Product, Settled};
use witness::Witness;

fn journal(cx: &mut Context) -> &mut Option<ManuallyDrop<Pending>> {
    // SAFETY: the decoder installs the journal before allocation, records each
    // unpublished block once and takes it only on refusal or publication.
    unsafe { cx.decode_journal() }
}

fn reclaim(pending: Pending, cx: &Context) {
    for b in pending.image.blocks.into_iter().skip(1) {
        if let Some(p) = NonNull::new(b.address as *mut u8) {
            // SAFETY: the block has never been published. Its children
            // are separate entries in the same allocation journal.
            unsafe {
                block::free_in(cx, p, b.charge);
            }
        }
    }
    if pending.scratch != 0 {
        unsafe { cx.current.payer() }.refund(pending.scratch);
    }
}

unsafe fn borrowed<'a>(header: *const hirsel_rt_kernel::provider::Buffer) -> &'a [u8] {
    // SAFETY: FORM lends an initialized, pinned sequence header and its range.
    unsafe {
        if (*header).len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts((*header).data, (*header).len)
        }
    }
}

/// The validator component linked today: the Rust CoreIR executor, until the
/// closed Hirsel reader and restricted executor replace it behind [`boundary`].
struct CoreIr<'r> {
    rules: &'r [u8],
}

/// The identity a witness with rules binds to [`CoreIr`]. The compiler's
/// envelope names the closed operation table's digest at cutover.
const CORE_IR: witness::Digest = *b"hirsel-core-eval CoreIR rules v1";

impl Component for CoreIr<'_> {
    fn digest(&self) -> witness::Digest {
        CORE_IR
    }

    fn run(&mut self, call: Call<'_>, admit: &mut Admit<'_>) -> Product {
        let mut executor = None;
        let result = (|| {
            admit(hirsel_data::guest::witness_charge(call.witness.plan.len()))?;
            let (schema, plan) = Plan::from_compiler(call.witness.plan)?;
            let executor = executor.insert(
                (!plan.hooks.is_empty())
                    .then(|| hirsel_core_eval::validate::Executor::new(self.rules, &call.limits)),
            );
            let mut none = hirsel_data::validate::NoRules;
            let run: &mut dyn hirsel_data::validate::Rules = match executor {
                Some(executor) => executor,
                None => &mut none,
            };
            Image::prepare(
                &schema,
                &plan,
                call.input,
                call.limits,
                call.key,
                admit,
                run,
            )
        })();
        Product {
            validator_steps: executor.flatten().map_or(0, |e| e.spent),
            result,
        }
    }
}

/// # Safety
/// FORM supplies live borrowed Witness and Bytes headers, the exact writable
/// result slot described by the witness, and the exclusively running context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_data_decode(
    cx: *mut Context,
    witness: *const hirsel_rt_kernel::provider::Buffer,
    bytes: *const hirsel_rt_kernel::provider::Buffer,
    input: u64,
    depth: u64,
    nodes: u64,
    collection: u64,
    decoded: u64,
    comparison: u64,
    diagnostics: u64,
    validation_steps: u64,
    validation_bytes: u64,
    output: *mut u8,
    site: u64,
) -> u8 {
    let limits = Limits::from([
        input,
        depth,
        nodes,
        collection,
        decoded,
        comparison,
        diagnostics,
        validation_steps,
        validation_bytes,
    ]);
    // SAFETY: both headers and their buffers remain borrowed across any slice
    // boundary. The witness's rule image is the string after its plan.
    let (rules, plan, bytes) =
        unsafe { (borrowed(witness.add(1)), borrowed(witness), borrowed(bytes)) };
    let witness = Witness {
        digest: if rules.is_empty() {
            witness::UNBOUND
        } else {
            CORE_IR
        },
        slot: None,
        plan,
        ops: rules,
    };
    let mut component = CoreIr { rules };
    // SAFETY: as this entry's own contract.
    match unsafe { boundary::decode(cx, &mut component, witness, bytes, limits, output, site) } {
        Settled::Committed => 0,
        Settled::Stopped => 1,
        Settled::Refused(kind) => refusal(unsafe { &mut *cx }, kind, site),
        settled @ (Settled::Witness(_) | Settled::Plan(_)) => linked(settled),
    }
}

#[cold]
#[expect(
    clippy::unreachable,
    reason = "CoreIr binds its own witness and builds its plans with hirsel-data's Builder"
)]
fn linked(settled: Settled) -> ! {
    unreachable!("the linked component refused its own witness or plan: {settled:?}")
}

#[expect(clippy::unreachable, reason = "document errors are guest values")]
fn refusal(cx: &mut Context, kind: ErrorKind, site: u64) -> u8 {
    match kind {
        ErrorKind::HostMemory => hirsel_rt_kernel::run_stop::stop_static(b"HostMemory"),
        ErrorKind::Capacity {
            requested,
            available,
        } => {
            // SAFETY: the allocating FORM call owns its prepaid failure cell.
            unsafe {
                causes::record_capacity(
                    cx,
                    hirsel_rt_kernel::limit::Capacity {
                        requested,
                        available,
                    },
                    site,
                );
            }
            1
        }
        _ => unreachable!("document errors are guest values"),
    }
}
