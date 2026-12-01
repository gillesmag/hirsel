use super::*;
use hirsel_rt_kernel::extent::HeapStock;
use hirsel_rt_kernel::fiber::stock::StackStock;
use hirsel_rt_kernel::units::memory::Memory;
use hirsel_rt_kernel::units::memory::Reclaim;
use hirsel_rt_kernel::{
    context,
    units::{
        here,
        launch::launch_planned,
        plan::{HostEnvelope, ReactorChoice, UntiedPlan},
    },
};

const MIB: usize = 1 << 20;

fn plan() -> UntiedPlan {
    UntiedPlan::derive(
        1,
        1,
        32 * MIB as u64,
        HostEnvelope::UNLIMITED,
        ReactorChoice::Readiness,
    )
    .unwrap()
}

fn run(plan: UntiedPlan, body: impl Fn() + Sync) {
    let pollers = hirsel_core_net::slot_readiness_pollers(1, here).unwrap();
    assert_eq!(
        launch_planned(
            plan,
            pollers,
            &|| {
                body();
                0
            },
            0
        )
        .unwrap(),
        0
    );
}

#[test]
fn shared_retention_cross_stock_eviction_and_idle_purge() {
    if hirsel_test_platform::process::run_isolated(
        "units::memory::tests::shared_retention_cross_stock_eviction_and_idle_purge",
    ) {
        return;
    }
    let plan = plan();
    assert_eq!(plan.retained_bytes, 4 * MIB);
    run(plan, || {
        let memory = &super::super::pool().memory;
        let stack = memory.take_task_stack();
        #[inline(never)]
        fn grow(frames: usize) {
            let mut frame = [0u8; 16 * 1024];
            std::hint::black_box(&mut frame);
            if frames > 1 {
                grow(frames - 1);
            }
            std::hint::black_box(&frame);
        }
        // SAFETY: the unused task stack is ours. No reference leaves grow.
        unsafe {
            stack.call(|| grow(128));
        }
        assert!(stack.committed_bytes() >= 2 * MIB);
        let mut fibers = hirsel_rt_kernel::units::Stock::default();
        fibers.recycle(stack);
        assert_eq!(
            memory.retention.lock().unwrap().used,
            hirsel_rt_kernel::fiber::COMMIT + hirsel_rt_kernel::extent::page_bytes()
        );

        for _ in 0..3 {
            memory.put_unit_stack(UnitStack::new(plan.unit_stack_bytes));
        }
        let slabs = (0..64)
            .map(|_| hirsel_rt_kernel::extent::allocate_slab(0).0)
            .collect::<Vec<_>>();
        for slab in slabs {
            memory.put_slab(slab);
        }
        assert_eq!(memory.retention.lock().unwrap().used, 4 * MIB);
        assert!(
            memory.cached_unit_stack().is_none(),
            "oldest unit stacks must give way to slabs"
        );
        assert_eq!(memory.retention.lock().unwrap().peak, 4 * MIB);

        // An emptied dedicated extent is shared stock as well.
        use hirsel_rt_kernel::block;
        let context = context::with_unit_heap(MIB as u64, context::default_keys());
        let bytes = 128 * 1024;
        let payer = unsafe { context.current.payer() };
        block::admit_storage(payer, Some(bytes as u64)).unwrap();
        let ptr = hirsel_rt_kernel::task_heap::allocation::allocate(
            &context,
            payer,
            bytes,
            8,
            block::PLAIN,
            true,
        );
        // SAFETY: this context owns the live allocation.
        unsafe { block::free_in(&context, ptr, bytes as u64) };
        assert!(memory.has_retained());

        // This is later than the pool's 100 ms idle release. The one worker
        // is asleep with no runnable unit until this timer fires.
        // Idle purge releases the slabs and the extent, and keeps at most the
        // warm floor: one unit stack for the plan's one worker and one task
        // stack. A wake that came while this unit ran (a map's reply that
        // finished before the unit left) ends one park early, so park until
        // the deadline.
        let deadline = super::super::now() + 200_000_000;
        while super::super::now() < deadline {
            super::super::park(Some(deadline));
        }
        assert!(!hirsel_rt_kernel::task_heap::has_retaining());
        let mut floor = 0;
        while memory.cached_unit_stack().is_some() {
            floor += 1;
        }
        assert!(floor <= 1, "{floor} unit stacks outlived idle purge");
        assert!(
            memory.retention.lock().unwrap().used
                <= hirsel_rt_kernel::fiber::COMMIT + hirsel_rt_kernel::extent::page_bytes()
        );
    });
}

#[test]
fn reclaim_queue_byte_bound_and_sync_fallback() {
    let mut plan = plan();
    plan.reclaim_bytes = 2 * MIB;
    plan.reclaim_slots = 128;
    let memory = Memory::new(plan);
    for _ in 0..4 {
        let stack = UnitStack::new(MIB - hirsel_rt_kernel::extent::page_bytes());
        assert_eq!(stack.len(), MIB);
        memory.release(stack.len(), Reclaim::UnitStack(stack));
    }
    let work = memory.work.lock().unwrap();
    assert_eq!(work.releases.len(), 2);
    assert_eq!(work.pending_bytes, 2 * MIB);
    assert_eq!(
        (work.sync_dispose_count, work.sync_dispose_bytes),
        (2, 2 * MIB)
    );
    drop(work);

    plan.reclaim_slots = 1;
    let memory = Memory::new(plan);
    for _ in 0..2 {
        let stack = UnitStack::new(MIB - hirsel_rt_kernel::extent::page_bytes());
        memory.release(stack.len(), Reclaim::UnitStack(stack));
    }
    let work = memory.work.lock().unwrap();
    assert_eq!((work.pending_slots, work.pending_bytes), (1, MIB));
    assert_eq!(work.sync_dispose_count, 1);
}

#[test]
fn ready_scratch_uses_byte_bounds() {
    if hirsel_test_platform::process::run_isolated(
        "units::memory::tests::ready_scratch_uses_byte_bounds",
    ) {
        return;
    }
    use super::super::{Ready, poll::push_arrival, running, take_xready};
    let plan = plan();
    assert_eq!(plan.ready_scratch_bytes, 4096);
    run(plan, || {
        let unit = running().unwrap();
        let mut delivered = Vec::new();
        for token in 0..1_000 {
            push_arrival(&unit, token, Ready::READABLE);
        }
        take_xready(|token, _| delivered.push(token));
        assert_eq!(delivered, (0..1_000).collect::<Vec<_>>());
        push_arrival(&unit, 1_001, Ready::READABLE);
        take_xready(|token, _| assert_eq!(token, 1_001));
        let entry = size_of::<(u64, Ready)>();
        let arrivals = unit.extensions().arrivals.lock().unwrap();
        assert!(arrivals.spare.capacity() * entry <= 4096);
        assert!(arrivals.queued.capacity() * entry <= 4096);
        hirsel_rt_kernel::tasks::check_ready_scratch();
    });
}

fn check_retention_accounting(memory: &Memory) -> usize {
    let shared_bytes = memory.retention.lock().unwrap().used;
    let total = memory.retained_used.load(Ordering::Acquire);
    assert_eq!(
        total, shared_bytes,
        "every stocked stack byte must be accounted in retained_used"
    );
    assert!(
        total <= memory.plan.retained_bytes,
        "stocked bytes {total} exceeded cap {}",
        memory.plan.retained_bytes
    );
    total
}

/// PACK-18: a Unit whose turn ended `Parked` holds no stack, however many
/// wait, and a wake starts each one's next turn on its own job and state.
#[test]
fn parked_turns_hold_no_stack_and_resume_their_own_state() {
    if hirsel_test_platform::process::run_isolated(
        "units::memory::tests::parked_turns_hold_no_stack_and_resume_their_own_state",
    ) {
        return;
    }
    const UNITS: usize = 50_000;
    static PARKED: AtomicUsize = AtomicUsize::new(0);
    static ENDED: AtomicUsize = AtomicUsize::new(0);
    static UNIT: [std::sync::atomic::AtomicPtr<hirsel_rt_kernel::units::Unit>; UNITS] =
        [const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; UNITS];
    static SENT: [std::sync::atomic::AtomicU64; UNITS] =
        [const { std::sync::atomic::AtomicU64::new(0) }; UNITS];
    static ANSWER: [std::sync::atomic::AtomicU64; UNITS] =
        [const { std::sync::atomic::AtomicU64::new(0) }; UNITS];
    let until = |ready: &dyn Fn() -> bool| {
        let limit = hirsel_rt_kernel::units::now() + 60_000_000_000;
        while !ready() {
            assert!(hirsel_rt_kernel::units::now() < limit);
            hirsel_rt_kernel::units::park(Some(hirsel_rt_kernel::units::now() + 1_000_000));
        }
    };
    run(plan(), || {
        let memory = &super::super::pool().memory;
        for i in 0..UNITS {
            // Each Unit keeps 1 KiB of its own across the park.
            let mut live = Some(vec![(i % 251) as u8; 1024]);
            let job =
                hirsel_rt_kernel::units::directory::Job::Turns(Box::new(Box::new(move || {
                    let Some(kept) = live.take_if(|_| !UNIT[i].load(Ordering::Acquire).is_null())
                    else {
                        let me = std::ptr::from_ref(&*hirsel_rt_kernel::units::running().unwrap())
                            .cast_mut();
                        UNIT[i].store(me, Ordering::Release);
                        PARKED.fetch_add(1, Ordering::AcqRel);
                        return hirsel_rt_kernel::tasks::root_run::Turn::Parked(None);
                    };
                    let sum: u64 = kept.iter().map(|&b| u64::from(b)).sum();
                    ANSWER[i].store(SENT[i].load(Ordering::Acquire) + sum, Ordering::Release);
                    ENDED.fetch_add(1, Ordering::AcqRel);
                    hirsel_rt_kernel::tasks::root_run::Turn::Done(())
                })));
            assert!(hirsel_rt_kernel::units::spawn_job(job).is_ok());
        }
        // Only the root, which runs this body, is left on a stack.
        until(&|| {
            PARKED.load(Ordering::Acquire) == UNITS
                && memory.turn_stacks.load(Ordering::Acquire) == 1
        });
        for i in 0..UNITS {
            SENT[i].store(7 * i as u64 + 1, Ordering::Release);
            // SAFETY: Unit records are never freed.
            hirsel_rt_kernel::units::wake(unsafe { &*UNIT[i].load(Ordering::Acquire) });
        }
        until(&|| ENDED.load(Ordering::Acquire) == UNITS);
        for i in 0..UNITS {
            assert_eq!(
                ANSWER[i].load(Ordering::Acquire),
                7 * i as u64 + 1 + 1024 * (i % 251) as u64
            );
        }
    });
}

#[test]
fn reclamation_budget_prioritizes_maps_without_starvation() {
    let mut plan = plan();
    plan.reclaim_bytes = 4 * MIB;
    plan.reclaim_slots = 4;
    let memory: &'static Memory = Box::leak(Box::new(Memory::new(plan)));
    let order = std::sync::Arc::new(Mutex::new(Vec::<u8>::new()));
    // Pre-fill reclamation queue to full budget BEFORE starting memory thread.
    for _ in 0..4 {
        let stack = UnitStack::new(MIB - hirsel_rt_kernel::extent::page_bytes());
        memory.release(stack.len(), Reclaim::UnitStack(stack));
    }
    // Queue 4 urgent map jobs while releases are already pending.
    let done = std::sync::Arc::new((Mutex::new(0usize), Condvar::new()));
    for i in 0..4u8 {
        let order = order.clone();
        let done = done.clone();
        memory.post(move || {
            order.lock().unwrap().push(i);
            let mut n = done.0.lock().unwrap();
            *n += 1;
            done.1.notify_all();
        });
    }
    let thread = memory.start(plan.memory_stack_bytes).unwrap();
    {
        let mut n = done.0.lock().unwrap();
        while *n < 4 {
            n = done.1.wait(n).unwrap();
        }
    }
    assert_eq!(*order.lock().unwrap(), vec![0, 1, 2, 3]);
    // Shut down memory thread and verify all queued releases drained cleanly.
    drop(thread);
    let work = memory.work.lock().unwrap();
    assert_eq!((work.pending_slots, work.pending_bytes), (0, 0));
    assert_eq!(work.trace.releases_disposed, 4);
}
