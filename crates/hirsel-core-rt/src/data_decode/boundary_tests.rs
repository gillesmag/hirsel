//! Decode-boundary laws: each decode runs in a real root task. The real payer
//! (`Context::available`) and step account (`hirsel_core_step_remaining`)
//! observe the guest's debit; the destination bytes observe publication.
use super::boundary::{
    self, Admit, Call, Component, PlanFault, Product, Settled, WORKSPACE_FLOOR, check,
};
use super::witness::{Digest, MAGIC, Refusal, Slot, UNBOUND, VERSION, Witness};
use hirsel_data::{ErrorKind, Limits, ReadFault, image::BlockImage, image::Image};
use hirsel_rt_kernel::steps::{
    hirsel_core_step_catch, hirsel_core_step_enter, hirsel_core_step_leave,
    hirsel_core_step_remaining,
};
use hirsel_rt_kernel::{Context, block};
use std::{cell::RefCell, ptr::NonNull};

thread_local! {
    static BODY: RefCell<Option<Box<dyn FnOnce(*mut Context)>>> = RefCell::new(None);
}

unsafe extern "C" fn root(cx: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
    if let Some(body) = BODY.with(|b| b.borrow_mut().take()) {
        body(cx);
    }
    0
}

/// Run `f` as a root task. It must not panic: observations come back out.
fn in_task<R: 'static>(f: impl FnOnce(*mut Context) -> R + 'static) -> R {
    let out = std::rc::Rc::new(RefCell::new(None));
    let slot = out.clone();
    BODY.with(|b| *b.borrow_mut() = Some(Box::new(move |cx| *slot.borrow_mut() = Some(f(cx)))));
    crate::tasks_tests::run(root, ());
    #[expect(clippy::unwrap_used, reason = "the root ran the body")]
    out.borrow_mut().take().unwrap()
}

const LINKED: Digest = [7; 32];
const MARK: u64 = 0x5151_5151_5151_5151;
const SLOT: Slot = Slot { size: 16, align: 8 };
/// 64 plan bytes, 10 input bytes, input limit 1000: 64/32 + 10 + 1.
const WORK: u64 = 13;
const VALIDATOR: u64 = 50;
/// Scratch rows the stub admits in order.
const SCRATCH: [u64; 2] = [40, 24];
/// Output block charges: child 32, grandchild 16.
const OUTPUT: u64 = 48;
const PLAN: [u8; 64] = [0; 64];
const INPUT: [u8; 10] = [1; 10];

fn limits() -> Limits {
    Limits::from([1000, 64, 1000, 1000, 1 << 20, 1 << 20, 16, 1000, 4096])
}

fn witness<'a>(digest: Digest, ops: &'a [u8]) -> Witness<'a> {
    Witness {
        digest,
        slot: Some(SLOT),
        plan: &PLAN,
        ops,
    }
}

fn block(size: usize, align: u64, charge: u64, parent: Option<(usize, usize)>) -> BlockImage {
    BlockImage {
        bytes: vec![0; size],
        align,
        charge,
        graph: false,
        parent,
        address: 0,
    }
}

/// Root (16 B) -> child (24 B, charge 32) at 0 -> grandchild (8 B, charge 16)
/// at child offset 8. The child carries `MARK` at offset 0.
fn plan() -> Image {
    let mut child = block(24, 8, 32, Some((0, 0)));
    child.bytes[..8].copy_from_slice(&MARK.to_le_bytes());
    Image {
        blocks: vec![block(16, 8, 0, None), child, block(8, 8, 16, Some((1, 8)))],
    }
}

struct Stub {
    digest: Digest,
    host_bytes: u64,
    host_steps: u64,
    scratch: Vec<u64>,
    validator_steps: u64,
    fault: Option<ErrorKind>,
    plan: fn() -> Image,
    ran: Option<bool>,
}

impl Stub {
    fn new() -> Self {
        Self {
            digest: LINKED,
            host_bytes: 0,
            host_steps: 0,
            scratch: SCRATCH.to_vec(),
            validator_steps: VALIDATOR,
            fault: None,
            plan,
            ran: None,
        }
    }
}

impl Component for Stub {
    fn digest(&self) -> Digest {
        self.digest
    }

    fn run(&mut self, call: Call<'_>, admit: &mut Admit<'_>) -> Product {
        self.ran = Some(call.execute);
        let validator_steps = self.validator_steps;
        let result = (|| {
            for &n in &self.scratch {
                admit(n)?;
            }
            call.workspace.reserve(self.host_bytes)?;
            let mut x = 0u64;
            for i in 0..self.host_steps {
                x = std::hint::black_box(x.wrapping_add(i));
            }
            call.workspace.release(self.host_bytes);
            match self.fault.clone() {
                Some(kind) => Err(ReadFault::resource(kind)),
                None => Ok((self.plan)()),
            }
        })();
        Product {
            validator_steps,
            result,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    settled: Settled,
    /// Steps the guest paid inside its scope.
    steps: u64,
    /// Bytes the bound holds after the decode (published blocks freed).
    held: u64,
    /// Destination words after the decode, and the child's mark if published.
    output: [u64; 2],
    mark: Option<u64>,
    ran: Option<bool>,
}

/// Decode with `stub` inside a byte bound of `bytes` and a step scope of
/// `steps`, then free whatever was published and report what each observer saw.
fn decode(mut stub: Stub, w: Witness<'static>, bytes: u64, steps: u64) -> Seen {
    in_task(move |cx| unsafe {
        let mut out = [0xAAAA_AAAA_AAAA_AAAA_u64; 2];
        let entered = (*cx).limit_enter(bytes).is_ok() && (*cx).available() == bytes;
        let scoped = hirsel_core_step_enter(cx, steps);
        let settled = boundary::decode(
            cx,
            &mut stub,
            w,
            &INPUT,
            limits(),
            out.as_mut_ptr().cast(),
            9,
        );
        let left = hirsel_core_step_remaining(cx);
        let paid = if settled == Settled::Stopped {
            steps
        } else {
            steps - left
        };
        let mut mark = None;
        if settled == Settled::Committed {
            let child = out[0] as *mut u64;
            mark = Some(child.read());
            let grandchild = child.add(1).read() as *mut u8;
            block::free_in(&*cx, NonNull::new_unchecked(grandchild), 16);
            block::free_in(&*cx, NonNull::new_unchecked(child.cast()), 32);
        }
        // A caught step stop closes its scope; otherwise close it here.
        let caught = if settled == Settled::Stopped {
            hirsel_core_step_catch(cx).caught
        } else {
            hirsel_core_step_leave(cx);
            true
        };
        let held = bytes - (*cx).available();
        (*cx).limit_exit();
        let settled = if entered && scoped && caught {
            settled
        } else {
            Settled::Refused(ErrorKind::Invalid("fixture"))
        };
        Seen {
            settled,
            steps: paid,
            held,
            output: out,
            mark,
            ran: stub.ran,
        }
    })
}

const UNTOUCHED: [u64; 2] = [0xAAAA_AAAA_AAAA_AAAA; 2];
const ROOM: u64 = 1 << 16;

#[test]
fn guest_bytes_are_scratch_plus_output_once_at_one_less_exact_and_one_more() {
    let need = SCRATCH.iter().sum::<u64>() + OUTPUT;
    for (bytes, committed) in [(need - 1, false), (need, true), (need + 1, true)] {
        let seen = decode(Stub::new(), witness(LINKED, b"ops"), bytes, ROOM);
        assert_eq!(seen.held, 0, "{bytes}: every byte returns");
        assert_eq!(seen.steps, WORK + VALIDATOR, "{bytes}");
        if committed {
            assert_eq!(seen.settled, Settled::Committed, "{bytes}");
            assert_eq!(seen.mark, Some(MARK));
            assert_ne!(seen.output[0], 0);
        } else {
            // The child was physically allocated; the grandchild's 16 is refused.
            assert_eq!(
                seen.settled,
                Settled::Refused(ErrorKind::Capacity {
                    requested: 16,
                    available: 15
                })
            );
            assert_eq!(seen.output, UNTOUCHED);
        }
    }
}

#[test]
fn guest_steps_are_work_plus_validator_once_at_one_less_exact_and_one_more() {
    let need = WORK + VALIDATOR;
    for (steps, committed) in [(need - 1, false), (need, true), (need + 1, true)] {
        let seen = decode(Stub::new(), witness(LINKED, b"ops"), ROOM, steps);
        assert_eq!(seen.held, 0, "{steps}");
        if committed {
            assert_eq!(seen.settled, Settled::Committed, "{steps}");
            assert_eq!(seen.steps, need);
            assert_eq!(seen.mark, Some(MARK));
        } else {
            // The work was paid and the component ran: settlement stopped it.
            assert_eq!((seen.settled, seen.ran), (Settled::Stopped, Some(true)));
            assert_eq!(seen.output, UNTOUCHED);
        }
    }
}

#[test]
fn host_workspace_and_implementation_steps_never_reach_the_guest() {
    let light = decode(Stub::new(), witness(LINKED, b"ops"), ROOM, ROOM);
    let mut heavy = Stub::new();
    heavy.host_bytes = WORKSPACE_FLOOR;
    heavy.host_steps = 1_000_000;
    let heavy = decode(heavy, witness(LINKED, b"ops"), ROOM, ROOM);
    assert_eq!(light.settled, Settled::Committed);
    assert_eq!(
        (heavy.settled, heavy.steps, heavy.held, heavy.mark),
        (light.settled, light.steps, light.held, light.mark)
    );
    assert_eq!(light.steps, WORK + VALIDATOR);
    // Past the workspace is a host refusal, never a guest capacity charge.
    let mut over = Stub::new();
    over.host_bytes = u64::MAX;
    let over = decode(over, witness(LINKED, b"ops"), ROOM, ROOM);
    assert_eq!(over.settled, Settled::Refused(ErrorKind::HostMemory));
    assert_eq!((over.steps, over.held), (WORK + VALIDATOR, 0));
}

#[test]
fn validator_steps_settle_on_a_fault_and_the_scope_stop_wins_over_it() {
    let fault = ErrorKind::Capacity {
        requested: 9,
        available: 8,
    };
    let mut rejected = Stub::new();
    rejected.fault = Some(fault.clone());
    let seen = decode(rejected, witness(LINKED, b"ops"), ROOM, ROOM);
    assert_eq!(seen.settled, Settled::Refused(fault.clone()));
    assert_eq!((seen.steps, seen.held), (WORK + VALIDATOR, 0));
    assert_eq!(seen.output, UNTOUCHED);
    let mut stopped = Stub::new();
    stopped.fault = Some(fault.clone());
    let seen = decode(stopped, witness(LINKED, b"ops"), ROOM, WORK + VALIDATOR - 1);
    assert_eq!(seen.settled, Settled::Stopped);
    assert_eq!((seen.held, seen.output), (0, UNTOUCHED));
}

#[test]
fn a_refusal_mid_decode_releases_every_admitted_scratch_row_once() {
    let mut stub = Stub::new();
    stub.scratch = vec![100, 200, 300];
    let seen = decode(stub, witness(LINKED, b"ops"), 350, ROOM);
    assert_eq!(
        seen.settled,
        Settled::Refused(ErrorKind::Capacity {
            requested: 300,
            available: 50
        })
    );
    assert_eq!((seen.steps, seen.held), (WORK + VALIDATOR, 0));
    assert_eq!(seen.output, UNTOUCHED);
}

#[test]
fn a_mismatched_witness_is_refused_before_execution_and_empty_rules_run_none() {
    let seen = decode(Stub::new(), witness([8; 32], b"ops"), ROOM, ROOM);
    assert_eq!(seen.settled, Settled::Witness(Refusal::Digest));
    assert_eq!((seen.ran, seen.steps, seen.held), (None, 0, 0));
    assert_eq!(seen.output, UNTOUCHED);
    // Rules bound to no component cannot claim the linked one.
    let seen = decode(Stub::new(), witness(LINKED, b""), ROOM, ROOM);
    assert_eq!(
        (seen.settled, seen.ran),
        (Settled::Witness(Refusal::Digest), None)
    );
    let mut none = Stub::new();
    none.validator_steps = 0;
    let seen = decode(none, witness(UNBOUND, b""), ROOM, ROOM);
    assert_eq!(
        (seen.settled, seen.ran, seen.steps),
        (Settled::Committed, Some(false), WORK)
    );
}

fn header(magic: [u8; 4], version: u32, size: u64, align: u64, plan: u64) -> Vec<u8> {
    let mut b = magic.to_vec();
    b.extend_from_slice(&version.to_le_bytes());
    b.extend_from_slice(&LINKED);
    for w in [size, align, plan] {
        b.extend_from_slice(&w.to_le_bytes());
    }
    b
}

#[test]
fn the_envelope_opens_only_its_own_version_and_splits_plan_from_ops() {
    let mut good = header(MAGIC, VERSION, 16, 8, 3);
    good.extend_from_slice(b"abcops");
    let w = Witness::open(&good).unwrap();
    assert_eq!(
        (w.digest, w.slot, w.plan, w.ops),
        (LINKED, Some(SLOT), &b"abc"[..], &b"ops"[..])
    );
    assert_eq!(w.bind(LINKED), Ok(true));
    assert_eq!(w.bind([0; 32]), Err(Refusal::Digest));
    let refused = [
        (header(*b"HDW\x02", VERSION, 16, 8, 0), Refusal::Magic),
        (
            header(MAGIC, VERSION + 1, 16, 8, 0),
            Refusal::Version(VERSION + 1),
        ),
        (
            header(MAGIC, VERSION, 16, 8, 0)[..55].to_vec(),
            Refusal::Truncated,
        ),
        (header(MAGIC, VERSION, 16, 8, 1), Refusal::Truncated),
        (header(MAGIC, VERSION, 0, 8, 0), Refusal::Slot),
        (header(MAGIC, VERSION, 16, 12, 0), Refusal::Slot),
        (MAGIC.to_vec(), Refusal::Truncated),
    ];
    for (bytes, refusal) in refused {
        assert_eq!(Witness::open(&bytes).err(), Some(refusal));
    }
}

#[test]
fn a_malformed_plan_is_refused_before_any_admission() {
    fn broken(f: fn(&mut Image)) -> Image {
        let mut p = plan();
        f(&mut p);
        p
    }
    let cases: [(fn(&mut Image), PlanFault); 9] = [
        (|p| p.blocks.clear(), PlanFault::Empty),
        (|p| p.blocks[0].parent = Some((0, 0)), PlanFault::Root),
        (|p| p.blocks[0].bytes.push(0), PlanFault::Root),
        (|p| p.blocks[2].align = 12, PlanFault::Align(2)),
        (|p| p.blocks[1].address = 0x1000, PlanFault::Address(1)),
        (|p| p.blocks[2].parent = None, PlanFault::Orphan(2)),
        (|p| p.blocks[1].parent = Some((1, 0)), PlanFault::Parent(1)),
        (|p| p.blocks[2].parent = Some((1, 17)), PlanFault::Offset(2)),
        (|p| p.blocks[2].parent = Some((0, 4)), PlanFault::Overlap(2)),
    ];
    for (f, fault) in cases {
        assert_eq!(check(&broken(f), Some(SLOT)), Err(fault));
    }
    assert_eq!(check(&plan(), Some(SLOT)), Ok(()));
    // Through the boundary: no block is admitted, scratch returns, nothing is written.
    let mut stub = Stub::new();
    stub.plan = || broken(|p| p.blocks[2].parent = Some((1, usize::MAX - 4)));
    let seen = decode(stub, witness(LINKED, b"ops"), ROOM, ROOM);
    assert_eq!(seen.settled, Settled::Plan(PlanFault::Offset(2)));
    assert_eq!(
        (seen.steps, seen.held, seen.output),
        (WORK + VALIDATOR, 0, UNTOUCHED)
    );
}
