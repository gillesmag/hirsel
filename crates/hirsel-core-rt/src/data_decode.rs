//! FORM data_decode. A task owns its uncommitted decode image across step
//! checkpoints and task-heap allocations, either of which can abandon a fiber.
use hirsel_data::{ErrorKind, Limits, ReadFault, guest::Plan, image::Image};
use hirsel_rt_kernel::steps;
use hirsel_rt_kernel::{Context, block, causes};
use std::{mem::ManuallyDrop, ptr::NonNull};

use hirsel_rt_kernel::data_decode::{Pending, discard};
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

/// # Safety
/// FORM supplies live borrowed Witness and Bytes headers, the exact writable
/// result slot described by the witness, and the exclusively running context.
#[unsafe(no_mangle)]
#[expect(
    clippy::unwrap_used,
    reason = "a decode holds its journal until it settles"
)]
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
    let (rules, witness, bytes) =
        unsafe { (borrowed(witness.add(1)), borrowed(witness), borrowed(bytes)) };
    let work = hirsel_data::guest::steps(witness.len(), bytes.len(), limits);
    // SAFETY: debit on the task fiber, before any host-stack frame or live scratch.
    if !unsafe { steps::take_many(cx, work, site) } {
        return 1;
    }
    // SAFETY: FORM gives the task exclusive context access through this operation.
    let context = unsafe { &mut *cx };
    *journal(context) = Some(ManuallyDrop::new(Pending {
        scratch: 0,
        image: Image::default(),
        reclaim,
    }));
    let payer = unsafe { context.current.payer() };
    let key = context.map_strong_key;
    let mut spent = 0;
    // SAFETY: preparation borrows the inputs synchronously. It admits scratch
    // without scheduling. The only data returned on the stack is a status.
    // Hooks run on this host stack in the evaluator's priced workspace.
    let result = unsafe {
        hirsel_rt_kernel::tasks::on_host_stack(
            false,
            #[cfg(feature = "prof")]
            site,
            || {
                let mut pay = |n| {
                    payer.admit(Some(n)).map_err(|c| {
                        ReadFault::resource(ErrorKind::Capacity {
                            requested: c.requested,
                            available: c.available,
                        })
                    })?;
                    journal(context).as_mut().unwrap().scratch += n;
                    Ok(())
                };
                pay(hirsel_data::guest::witness_charge(witness.len()))?;
                let (schema, plan) = Plan::from_compiler(witness)?;
                let mut executor = (!plan.hooks.is_empty())
                    .then(|| hirsel_core_eval::validate::Executor::new(rules, &limits));
                let mut none = hirsel_data::validate::NoRules;
                let run: &mut dyn hirsel_data::validate::Rules = match &mut executor {
                    Some(executor) => executor,
                    None => &mut none,
                };
                let image = Image::prepare(&schema, &plan, bytes, limits, key, &mut pay, run);
                spent = executor.map_or(0, |executor| executor.spent);
                journal(context).as_mut().unwrap().image = image?;
                Ok::<_, ReadFault>(())
            },
        )
    };
    // The hooks' steps are the enclosing task's: its own refusal wins.
    // SAFETY: back on the task fiber, with the image journalled.
    if spent != 0 && !unsafe { steps::take_many(cx, spent, site) } {
        discard(unsafe { &mut *cx });
        return 1;
    }
    let context = unsafe { &mut *cx };
    if let Err(error) = result {
        discard(context);
        return refusal(context, error.kind, site);
    }
    let count = journal(context).as_ref().unwrap().image.blocks.len();
    for i in 1..count {
        let block_image = &journal(context).as_ref().unwrap().image.blocks[i];
        let charge = block_image.charge;
        let (size, align, graph) = (
            block_image.bytes.len(),
            block_image.align as usize,
            block_image.graph,
        );
        if let Err(c) = block::admit_storage(payer, Some(charge)) {
            discard(context);
            return refusal(
                context,
                ErrorKind::Capacity {
                    requested: c.requested,
                    available: c.available,
                },
                site,
            );
        }
        // Scratch keeps the admission refundable if the heap parks this task
        // for an extent and its generation ends before it receives the block.
        journal(context).as_mut().unwrap().scratch += charge;
        let p = block::allocate_guest(
            context,
            payer,
            charge,
            size,
            align,
            if graph { block::GRAPH } else { block::PLAIN },
        );
        journal(context).as_mut().unwrap().scratch -= charge;
        let blocks = &mut journal(context).as_mut().unwrap().image.blocks;
        blocks[i].address = p.as_ptr() as u64;
        let (parent, off) = blocks[i].parent.unwrap();
        blocks[parent].bytes[off..off + 8].copy_from_slice(&(p.as_ptr() as u64).to_le_bytes());
    }
    let pending = ManuallyDrop::into_inner(journal(context).take().unwrap());
    let image = pending.image;
    for (i, b) in image.blocks.into_iter().enumerate().rev() {
        let dest = if i == 0 { output } else { b.address as *mut u8 };
        // SAFETY: every block was admitted at precisely this size. The image
        // and destination are disjoint, and children are initialized first.
        unsafe {
            std::ptr::copy_nonoverlapping(b.bytes.as_ptr(), dest, b.bytes.len());
        }
    }
    payer.refund(pending.scratch);
    0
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
