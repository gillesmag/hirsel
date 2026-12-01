//! Sibling roots share allocation pages and a local task number. A parked
//! root's mailbox and outstanding charges remain private across a worker switch.
use hirsel_rt_kernel::funding::{
    DomainPool, Funding, Payer,
    charge::{Charge, ChargeCell},
};
use std::sync::Arc;

struct Parked(Funding);
// SAFETY: the worker unbinds the root before transferring exclusive custody.
unsafe impl Send for Parked {}

impl Parked {
    fn resume(self, available: u64, credit: u64) {
        self.0.bind();
        assert_eq!(self.0.available(), available);
        assert!(self.0.pending());
        self.0.drain_at_bind();
        assert!(!self.0.pending());
        assert_eq!(self.0.available(), available + credit);
        self.0.drain();
        assert_eq!(self.0.available(), available + credit);
        assert_eq!(self.0.zero_pins(), 0);
    }
}

struct Zero(Payer);
// SAFETY: this pin can only be released once, through the foreign refund path.
unsafe impl Send for Zero {}
impl Drop for Zero {
    fn drop(&mut self) {
        self.0.settle(0);
    }
}

#[test]
fn pooled_siblings_refund_only_the_original_unit_across_migration_and_retirement() {
    let pool = Arc::new(DomainPool::default());
    for nested in [false, true] {
        for retired in [false, true] {
            let first = pool.clone();
            let (parked, cell, zero) = std::thread::spawn(move || {
                // SAFETY: worker A has exclusive custody until unbinding below.
                let mut root = unsafe { first.root(128, &hirsel_rt_kernel::limit::OPERATIONS) };
                root.native();
                if nested {
                    root.enter(64).unwrap();
                }
                let payer = unsafe { root.unit_charge(41).unwrap() };
                payer.pin_zero();
                let cell = ChargeCell::new(Charge::new(payer, 41));
                if nested {
                    root.exit();
                }
                assert_eq!(root.available(), 87);
                Funding::unbind();
                ((!retired).then_some(Parked(root)), cell, Zero(payer))
            })
            .join()
            .unwrap();
            let second = pool.clone();
            std::thread::spawn(move || {
                // SAFETY: worker B owns this fresh root through its final drop.
                let root = unsafe { second.root(128, &hirsel_rt_kernel::limit::OPERATIONS) };
                root.bind();
                let payer = unsafe { root.unit_charge(19).unwrap() };
                assert!(cell.take_charge(payer).is_none());
                drop((cell, zero));
                assert!(!root.pending());
                root.drain();
                assert_eq!(root.available(), 109);
                payer.settle(19);
                assert_eq!(root.available(), 128);
            })
            .join()
            .unwrap();
            if let Some(parked) = parked {
                std::thread::spawn(move || parked.resume(87, 41))
                    .join()
                    .unwrap();
            }
        }
    }
    assert_eq!(Arc::strong_count(&pool), 1);
}

#[test]
fn pooled_pages_survive_their_spawner_and_reclaim_every_vacancy() {
    let pool = Arc::new(DomainPool::default());
    let observer = Arc::downgrade(&pool);
    let mut charges = Vec::new();
    // More than two full pages, regardless of the host's Domain layout.
    for i in 0..385 {
        // SAFETY: the test owns each distinct Unit until its root retires.
        let root = unsafe { pool.root(997, &hirsel_rt_kernel::limit::OPERATIONS) };
        let bytes = i + 1;
        let payer = unsafe { root.unit_charge(bytes).unwrap() };
        charges.push(ChargeCell::new(Charge::new(payer, bytes)));
    }
    drop(pool);
    assert!(observer.upgrade().is_some());
    // Return from different threads in interleaved page order. Full pages
    // rejoin the vacancy list, then leave it as their last charge retires.
    let mut workers = (0..4).map(|_| Vec::new()).collect::<Vec<_>>();
    for (index, charge) in charges.into_iter().enumerate() {
        workers[index % 4].push(charge);
    }
    std::thread::scope(|scope| {
        for worker in workers {
            scope.spawn(move || drop(worker));
        }
    });
    assert!(observer.upgrade().is_none());
}

#[test]
fn unit_take_releases_the_retired_payers_last_page() {
    let pool = Arc::new(DomainPool::default());
    let observer = Arc::downgrade(&pool);
    // SAFETY: this worker owns both the Unit and its original connection charge.
    let root = unsafe { pool.root(128, &hirsel_rt_kernel::limit::OPERATIONS) };
    let payer = unsafe { root.unit_charge(23).unwrap() };
    drop((root, pool));
    assert!(observer.upgrade().is_some());
    payer.settle_at_unit(23);
    assert!(observer.upgrade().is_none());
}

#[test]
fn parked_abi_settles_the_startup_payer_on_remount_and_abandonment() {
    use hirsel_rt_kernel::{
        HelperAbi, HelperBindings,
        cause_data::CauseData,
        causes,
        context::{AbiControl, AbiScopes},
        unit::files::HostFiles,
    };

    struct Detached {
        abi: Box<HelperAbi>,
        launch: Arc<HelperBindings>,
        control: AbiControl,
        scopes: Option<Box<AbiScopes>>,
    }
    // SAFETY: the spawning worker detaches the heap and transfers sole custody.
    unsafe impl Send for Detached {}

    impl Detached {
        fn finish(self, abandon: bool, nested: bool, site: usize) {
            let Self {
                abi,
                launch,
                control,
                scopes,
            } = self;
            if abandon {
                // SAFETY: park returned these for this ABI and launch.
                unsafe { abi.abandon(control, scopes, &launch) };
            } else {
                // SAFETY: as above.
                let mut context = unsafe { abi.mount(control, scopes, &launch) };
                context.current.bind();
                assert_eq!(context.site_owner.addr(), site);
                if nested {
                    assert_eq!(context.available(), 128);
                    context.limit_exit();
                }
                drop(context);
            }
            drop(abi);
            Funding::unbind();
        }
    }

    let sites = hirsel_core_layout::source_positions::encode_source_table(&[]);
    let owner = CauseData::new(b"park", &sites).unwrap();
    for nested in [false, true] {
        for abandon in [false, true] {
            let mut context = hirsel_rt_kernel::context::new(4096);
            context.current.native();
            let original = context.current.clone();
            causes::task_start(&mut context).unwrap();
            if nested {
                context.limit_enter(128).unwrap();
                context.site_owner = owner.as_ptr();
            }
            let site = context.site_owner.addr();
            let bindings = context.helper_bindings(4096, None, None);
            // SAFETY: Detached keeps the bindings through the ABI's last use.
            let abi = Box::new(unsafe { HelperAbi::new(&bindings) });
            context.host_files = HostFiles::Helper(&abi.files);
            // SAFETY: no guest runs and the file slot stays pinned in abi.
            let (control, scopes) = unsafe {
                context.share_heap(hirsel_rt_kernel::task_heap::executing::new_heap());
                context.detach_shared_heap();
                abi.park(context, &bindings)
            };
            Funding::unbind();
            let parked = Detached {
                abi,
                launch: bindings,
                control,
                scopes,
            };
            std::thread::spawn(move || parked.finish(abandon, nested, site))
                .join()
                .unwrap();
            original.bind();
            original.drain_at_bind();
            assert_eq!(
                original.available(),
                4096,
                "nested={nested}, abandon={abandon}"
            );
            Funding::unbind();
        }
    }
}
