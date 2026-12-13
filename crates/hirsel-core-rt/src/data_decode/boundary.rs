//! The single-charge decode boundary. A validator component runs in its
//! own execution context on the host stack, against a bounded host workspace.
//! It returns a plan: block bytes, alignment, parent and offset indices, one
//! logical charge per block, the validator steps it spent and success or a
//! typed fault. Native code owns the payer. It feeds scratch admissions in
//! order, settles the validator steps on every return, checks the whole plan
//! and only then admits, allocates, patches and publishes. The guest pays the
//! specified decode work and the actual validation work exactly once; the
//! component's own allocations and instructions never reach the guest.
use super::witness::{Digest, Refusal, Slot, Witness};
use super::{journal, reclaim};
use hirsel_core_layout::map_hash::PreparedKey;
use hirsel_data::{ErrorKind, Limits, ReadFault, image::Image};
use hirsel_rt_kernel::data_decode::{Pending, discard};
use hirsel_rt_kernel::{Context, block, steps};
use std::mem::ManuallyDrop;

/// Ordered scratch admission: reserve `n` logical bytes before using them.
pub type Admit<'a> = dyn FnMut(u64) -> Result<(), ReadFault> + 'a;

/// The host-side memory a component may use for its own implementation.
/// It is never charged to the guest; exhausting it is a host refusal.
#[derive(Debug)]
pub struct Workspace {
    cap: u64,
    used: u64,
    peak: u64,
}

impl Workspace {
    pub fn new(cap: u64) -> Self {
        Self {
            cap,
            used: 0,
            peak: 0,
        }
    }

    /// The workspace a decode under `limits` receives.
    pub fn for_limits(limits: &Limits) -> Self {
        let bytes = |n: usize| n as u64;
        Self::new(
            bytes(limits.input_bytes)
                .saturating_add(bytes(limits.decoded_bytes))
                .saturating_add(limits.validation_bytes)
                .saturating_add(WORKSPACE_FLOOR),
        )
    }

    pub fn reserve(&mut self, n: u64) -> Result<(), ReadFault> {
        match self.used.checked_add(n).filter(|&u| u <= self.cap) {
            Some(u) => {
                self.used = u;
                self.peak = self.peak.max(u);
                Ok(())
            }
            None => Err(ReadFault::resource(ErrorKind::HostMemory)),
        }
    }

    pub fn release(&mut self, n: u64) {
        self.used = self.used.saturating_sub(n);
    }

    pub fn peak(&self) -> u64 {
        self.peak
    }
}

/// Fixed implementation headroom beyond the decode's own byte limits.
pub const WORKSPACE_FLOOR: u64 = 1 << 20;

/// One private call into the component.
pub struct Call<'a> {
    pub witness: Witness<'a>,
    pub input: &'a [u8],
    pub limits: Limits,
    pub key: PreparedKey,
    /// Whether the witness's validator operations run (see [`Witness::bind`]).
    pub execute: bool,
    pub workspace: &'a mut Workspace,
}

/// What the component hands back. `validator_steps` travels outside the
/// result so a rejection or fault still settles them.
pub struct Product {
    pub validator_steps: u64,
    /// The plan in parent-before-child order, or the fault that ended the
    /// work. A document report is a successful plan holding `Error`.
    pub result: Result<Image, ReadFault>,
}

/// The private runtime component behind `data_decode`.
pub trait Component {
    /// The identity of the validator operations this component runs.
    fn digest(&self) -> Digest;
    fn run(&mut self, call: Call<'_>, admit: &mut Admit<'_>) -> Product;
}

/// A plan the native side refuses to commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanFault {
    Empty,
    /// The root has a parent, or does not fill the witness's slot.
    Root,
    /// Block `i`'s alignment is not a power of two.
    Align(usize),
    /// Block `i` carries an address: components never write one.
    Address(usize),
    /// Block `i` (not the root) has no parent.
    Orphan(usize),
    /// Block `i`'s parent is not an earlier block.
    Parent(usize),
    /// Block `i`'s pointer slot is outside its parent.
    Offset(usize),
    /// Block `i`'s pointer slot overlaps another block's.
    Overlap(usize),
}

/// Check the whole plan before any admission. Parents precede children, so
/// a passing plan is a tree rooted at block 0.
pub fn check(image: &Image, slot: Option<Slot>) -> Result<(), PlanFault> {
    let root = image.blocks.first().ok_or(PlanFault::Empty)?;
    if root.parent.is_some()
        || slot.is_some_and(|s| s.size != root.bytes.len() as u64 || s.align != root.align)
    {
        return Err(PlanFault::Root);
    }
    let mut slots = Vec::with_capacity(image.blocks.len());
    for (i, b) in image.blocks.iter().enumerate() {
        if !b.align.is_power_of_two() {
            return Err(PlanFault::Align(i));
        }
        if b.address != 0 {
            return Err(PlanFault::Address(i));
        }
        if i == 0 {
            continue;
        }
        let (parent, off) = b.parent.ok_or(PlanFault::Orphan(i))?;
        if parent >= i {
            return Err(PlanFault::Parent(i));
        }
        if off
            .checked_add(8)
            .is_none_or(|end| end > image.blocks[parent].bytes.len())
        {
            return Err(PlanFault::Offset(i));
        }
        slots.push((parent, off, i));
    }
    slots.sort_unstable();
    for w in slots.windows(2) {
        if w[0].0 == w[1].0 && w[1].1 < w[0].1 + 8 {
            return Err(PlanFault::Overlap(w[1].2));
        }
    }
    Ok(())
}

/// How one decode ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled {
    /// The destination holds the result and every scratch byte is refunded.
    Committed,
    /// The enclosing step scope stopped; its cause is recorded.
    Stopped,
    /// A resource refusal: nothing published, the destination untouched.
    Refused(ErrorKind),
    /// The witness was refused before execution.
    Witness(Refusal),
    /// The component's plan was refused before any admission.
    Plan(PlanFault),
}

/// Run one decode through `component` and commit its plan into `output`.
///
/// # Safety
/// `cx` is the exclusively running task's context. `output` is writable for
/// the root block, which [`check`] holds to the witness's slot when it names one.
pub unsafe fn decode(
    cx: *mut Context,
    component: &mut dyn Component,
    witness: Witness<'_>,
    input: &[u8],
    limits: Limits,
    output: *mut u8,
    site: u64,
) -> Settled {
    let execute = match witness.bind(component.digest()) {
        Ok(execute) => execute,
        Err(r) => return Settled::Witness(r),
    };
    let work = hirsel_data::guest::steps(witness.plan.len(), input.len(), limits);
    // SAFETY: debit on the task fiber, before any host-stack frame or live scratch.
    if !unsafe { steps::take_many(cx, work, site) } {
        return Settled::Stopped;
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
    let mut workspace = Workspace::for_limits(&limits);
    // SAFETY: the component borrows the inputs synchronously on the host
    // stack. Admission never schedules; only the product comes back.
    let product = unsafe {
        hirsel_rt_kernel::tasks::on_host_stack(
            false,
            #[cfg(feature = "prof")]
            site,
            || {
                let mut admit = |n| {
                    payer.admit(Some(n)).map_err(|c| {
                        ReadFault::resource(ErrorKind::Capacity {
                            requested: c.requested,
                            available: c.available,
                        })
                    })?;
                    #[expect(clippy::unwrap_used, reason = "the journal is installed")]
                    let pending = journal(context).as_mut().unwrap();
                    pending.scratch += n;
                    Ok(())
                };
                let call = Call {
                    witness,
                    input,
                    limits,
                    key,
                    execute,
                    workspace: &mut workspace,
                };
                component.run(call, &mut admit)
            },
        )
    };
    // Journal the plan before settling: a step checkpoint can abandon the fiber.
    let context = unsafe { &mut *cx };
    let fault = match product.result {
        Ok(image) => {
            #[expect(clippy::unwrap_used, reason = "the journal is installed")]
            let pending = journal(context).as_mut().unwrap();
            pending.image = image;
            None
        }
        Err(fault) => Some(fault.kind),
    };
    // Validation steps are the enclosing task's: its own refusal wins over
    // any fault or report the component returned.
    // SAFETY: back on the task fiber, with every admitted byte journalled.
    if product.validator_steps != 0
        && !unsafe { steps::take_many(cx, product.validator_steps, site) }
    {
        discard(unsafe { &mut *cx });
        return Settled::Stopped;
    }
    let context = unsafe { &mut *cx };
    if let Some(kind) = fault {
        discard(context);
        return Settled::Refused(kind);
    }
    #[expect(clippy::unwrap_used, reason = "the journal is installed")]
    let checked = check(&journal(context).as_ref().unwrap().image, witness.slot);
    if let Err(fault) = checked {
        discard(context);
        return Settled::Plan(fault);
    }
    // SAFETY: back on the fiber with an exclusive context and a checked plan.
    unsafe { commit(context, output) }
}

/// Admit, allocate and patch each journalled block in plan order, then publish.
#[expect(
    clippy::unwrap_used,
    reason = "a decode holds its journal until it settles"
)]
unsafe fn commit(context: &mut Context, output: *mut u8) -> Settled {
    let payer = unsafe { context.current.payer() };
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
            return Settled::Refused(ErrorKind::Capacity {
                requested: c.requested,
                available: c.available,
            });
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
    for (i, b) in pending.image.blocks.into_iter().enumerate().rev() {
        let dest = if i == 0 { output } else { b.address as *mut u8 };
        // SAFETY: every block was admitted at precisely this size. The image
        // and destination are disjoint, and children are initialized first.
        unsafe {
            std::ptr::copy_nonoverlapping(b.bytes.as_ptr(), dest, b.bytes.len());
        }
    }
    payer.refund(pending.scratch);
    Settled::Committed
}
