//! Host-level sim-world verification tests (`CrossedSocket::SimWorld`, `Carrier::SimWorld`,
//! `RunGrants::sim_world`, `sim_world::{net_provider, fs_provider}`, and `UnitSocket`
//! refusal parity for split halves, TLS streams, and `Cell::Port` virtual sockets).

use hirsel_rt_host::{
    host_file::{Files, RunGrants},
    net::{TcpOrigin, TcpRoute},
    sim_world::{
        SIM_NET_TAG, bind_sim_world, fs_provider as sim_world_fs_provider,
        net_provider as sim_world_net_provider,
    },
};
use hirsel_rt_kernel::{
    Context,
    process::{Config, MainResult},
    provider::{IoError, Outcome, Request, Step},
    readiness::Readies,
    run_stop::{EndReason, Execution, run_contained_worker},
    sim_hooks::{
        self, ArrivalLaneKey, CrossingPoint, SimArrival, SimClockId, SimEventSeq, SimHooks,
        SimNetAddr, SimObjectId, SimUdpCreateOpts, SimUdpRxDesc, SimUdpTxDesc, SimUnitId,
        install_sim_hooks,
    },
    tasks::SchedulerProvider,
    unit::{UnitKey, files::detach as unit_files_detach},
    units::Ready,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static DETACHED_NET_ID: AtomicU64 = AtomicU64::new(0);
static ATTACHED_NET_ID: AtomicU64 = AtomicU64::new(0);
static ATTACHED_LOCAL_KEY: AtomicU64 = AtomicU64::new(0);
static DETACHED_UDP_ID: AtomicU64 = AtomicU64::new(0);
static ATTACHED_UDP_ID: AtomicU64 = AtomicU64::new(0);
static RELEASED_UDP_ID: AtomicU64 = AtomicU64::new(0);

fn stub_crossing(_: CrossingPoint) {}
fn stub_unit_id() -> SimUnitId {
    SimUnitId(0)
}
fn stub_obj_id() -> SimObjectId {
    SimObjectId(1)
}
fn stub_clock_id() -> SimClockId {
    SimClockId(0)
}
fn stub_seq() -> SimEventSeq {
    SimEventSeq(0)
}
fn stub_now() -> u64 {
    0
}
fn stub_spawned(_: UnitKey) -> SimUnitId {
    SimUnitId(0)
}
fn stub_outside_begin(_: &hirsel_rt_kernel::readiness::Readies) {}
fn stub_unit_for_key(_: UnitKey) -> Option<SimUnitId> {
    None
}
fn stub_cur_unit() -> Option<SimUnitId> {
    Some(SimUnitId(0))
}
fn stub_task_seed() -> Option<u64> {
    None
}
fn stub_enqueue(_: ArrivalLaneKey, a: SimArrival) -> Result<(), SimArrival> {
    Err(a)
}
fn stub_reg_obj(_: usize) -> SimObjectId {
    SimObjectId(0)
}
fn stub_unreg_obj(_: usize) {}
fn stub_clock_create(_: u64, _: u64, _: bool) -> SimClockId {
    SimClockId(0)
}
fn stub_clock_read(_: SimClockId) -> u64 {
    0
}
fn stub_clock_adv(_: SimClockId, _: u64, _: Option<u64>) {}
fn stub_clock_wall(_: SimClockId, _: u64) {}
fn stub_clock_wait(_: SimClockId, _: u64, _: u64, _: bool) -> bool {
    true
}
fn stub_clock_arm(_: SimClockId, _: u64, _: bool, _: &Readies, _: u64) -> Option<(u64, u64)> {
    None
}
fn stub_clock_idle(_: SimClockId, _: u64, _: bool) -> bool {
    true
}
fn stub_clock_idle_ans(_: SimClockId, _: u64) -> Option<u64> {
    None
}
fn stub_clock_cancel(_: SimClockId, _: u64) {}
fn stub_clock_withdraw(_: SimClockId) {}
fn stub_clock_bind_tel(_: SimClockId) {}
fn stub_bind_tel() {}
fn stub_tel_stamp() -> Option<u64> {
    None
}
fn stub_net_listen(addr: SimNetAddr, _: u16) -> Result<(SimObjectId, SimNetAddr), IoError> {
    Ok((SimObjectId(42), addr))
}
fn stub_net_connect(addr: SimNetAddr, _: bool) -> Result<(SimObjectId, SimNetAddr), IoError> {
    Ok((SimObjectId(43), addr))
}
fn stub_net_accept(_: SimObjectId, _: u64) -> Result<Option<(SimObjectId, SimNetAddr)>, IoError> {
    Ok(None)
}
fn stub_net_ready(_: SimObjectId, _: u64) -> Result<bool, IoError> {
    Ok(true)
}
fn stub_net_recv(_: SimObjectId, _: &mut [u8], _: u64) -> Result<Option<usize>, IoError> {
    Ok(Some(0))
}
fn stub_net_send(_: SimObjectId, _: &[u8], _: &[u8], _: u64) -> Result<Option<usize>, IoError> {
    Ok(Some(0))
}
fn stub_net_addr(_: SimObjectId) -> Result<SimNetAddr, IoError> {
    Ok(SimNetAddr::default())
}
fn stub_net_resolve(_: &str, _: usize) -> Result<Vec<SimNetAddr>, IoError> {
    Ok(Vec::new())
}
fn stub_net_abort(_: SimObjectId, _: u64) {}
fn stub_net_release(_: SimObjectId, _: u8) {}
fn stub_net_detach(id: SimObjectId) {
    DETACHED_NET_ID.store(id.0, Ordering::SeqCst);
}
fn stub_net_attach(id: SimObjectId, local_key: u64) -> Ready {
    ATTACHED_NET_ID.store(id.0, Ordering::SeqCst);
    ATTACHED_LOCAL_KEY.store(local_key, Ordering::SeqCst);
    Ready::READABLE
}
fn stub_udp_create(opts: SimUdpCreateOpts) -> Result<(Vec<SimObjectId>, SimNetAddr), IoError> {
    Ok((vec![SimObjectId(77)], opts.endpoint))
}
fn stub_udp_addr(_: SimObjectId) -> Result<SimNetAddr, IoError> {
    Ok(SimNetAddr::default())
}
fn stub_udp_send(_: SimObjectId, _: &[u8], _: &[SimUdpTxDesc]) -> Result<usize, IoError> {
    Ok(0)
}
fn stub_udp_recv(
    _: SimObjectId,
    _: &mut [u8],
    _: usize,
    _: bool,
    _: u64,
) -> Result<Option<(usize, Vec<SimUdpRxDesc>)>, IoError> {
    Ok(Some((0, Vec::new())))
}
fn stub_udp_abort(_: SimObjectId, _: u64) {}
fn stub_udp_release(id: SimObjectId) {
    RELEASED_UDP_ID.store(id.0, Ordering::SeqCst);
}
fn stub_udp_detach(id: SimObjectId) {
    DETACHED_UDP_ID.store(id.0, Ordering::SeqCst);
}
fn stub_udp_attach(id: SimObjectId) {
    ATTACHED_UDP_ID.store(id.0, Ordering::SeqCst);
}
fn stub_net_listen_with(
    addr: SimNetAddr,
    _: u16,
    _: hirsel_core_net::tcp_options::TcpOptions,
    _: Option<SimClockId>,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    Ok((SimObjectId(1), addr))
}
fn stub_net_connect_with(
    addr: SimNetAddr,
    _: bool,
    _: hirsel_core_net::tcp_options::TcpOptions,
    _: Option<SimClockId>,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    Ok((SimObjectId(2), addr))
}
fn stub_net_tcp_set_option(
    _: SimObjectId,
    _: hirsel_core_net::tcp_options::TcpOptionUpdate,
) -> Result<(), IoError> {
    Ok(())
}
fn stub_net_tcp_quick_ack(_: SimObjectId) -> Result<(), IoError> {
    Ok(())
}
fn stub_net_tcp_options(
    _: SimObjectId,
) -> Result<hirsel_core_net::tcp_options::TcpEffectiveOptions, IoError> {
    Err(IoError { tag: 8, code: 0 })
}
fn stub_net_tcp_info(_: SimObjectId) -> Result<hirsel_core_net::tcp_options::TcpInfo, IoError> {
    Err(IoError { tag: 8, code: 0 })
}
fn stub_net_recv_stamped(
    _: SimObjectId,
    _: &mut [u8],
    _: u64,
) -> Result<Option<(usize, Option<hirsel_core_net::tcp_options::RxStamp>)>, IoError> {
    Ok(None)
}
fn stub_net_socket_meta(_: SimObjectId) -> Option<hirsel_rt_kernel::sim_hooks::SimSocketMeta> {
    None
}
fn stub_net_shared_open(_: &hirsel_rt_kernel::readiness::Readies) -> SimObjectId {
    SimObjectId(1)
}
fn stub_net_shared_close(_: SimObjectId) {}
fn stub_net_shared_pending(_: SimObjectId) -> bool {
    false
}
fn stub_net_shared_add_member(
    _: SimObjectId,
    _: SimObjectId,
    _: u64,
    _: Option<u64>,
) -> Result<(), IoError> {
    Ok(())
}
fn stub_net_shared_credit(_: SimObjectId, _: u64, _: u64) {}
fn stub_net_shared_remove_member(_: SimObjectId, _: SimObjectId, _: u64) {}
fn stub_net_shared_take(
    _: SimObjectId,
    _: &mut [u8],
    _: bool,
) -> Option<hirsel_rt_kernel::sim_hooks::SimSharedTaken> {
    None
}
fn stub_net_shared_add_writer(_: SimObjectId, _: SimObjectId, _: u64) -> Result<bool, IoError> {
    Ok(false)
}
fn stub_net_shared_remove_writer(_: SimObjectId, _: SimObjectId, _: u64) {}
fn stub_net_shared_send(
    _: SimObjectId,
    _: SimObjectId,
    _: u64,
    _: &[u8],
    _: &[u8],
    _: bool,
) -> hirsel_rt_kernel::sim_hooks::SimSharedSent {
    hirsel_rt_kernel::sim_hooks::SimSharedSent::Blocked
}
fn stub_net_shared_writable(_: SimObjectId) -> Option<u64> {
    None
}
fn stub_net_shared_tx_stamp(_: SimObjectId) -> Option<hirsel_core_net::tcp_options::TxStamp> {
    None
}
fn stub_net_shared_tx_stamps_dropped(_: SimObjectId) -> u64 {
    0
}
fn stub_net_control(_: &str, _: &str) -> Result<bool, IoError> {
    Ok(false)
}
fn stub_fs_request(_: *mut Request, _: u64) -> Step {
    Step::default()
}
fn stub_fs_abort(_: *mut Request, _: u64, _: u8) -> Outcome {
    Outcome::default()
}

static TEST_HOOKS: SimHooks = SimHooks {
    on_crossing: stub_crossing,
    next_unit_id: stub_unit_id,
    next_object_id: stub_obj_id,
    next_clock_id: stub_clock_id,
    next_event_seq: stub_seq,
    now_world_ns: stub_now,
    on_unit_spawned: stub_spawned,
    on_outside_begin: stub_outside_begin,
    unit_id_for_key: stub_unit_for_key,
    current_unit_id: stub_cur_unit,
    intra_unit_task_seed: stub_task_seed,
    enqueue_arrival: stub_enqueue,
    register_object: stub_reg_obj,
    object_id: stub_reg_obj,
    unregister_object: stub_unreg_obj,
    clock_create: stub_clock_create,
    clock_mono_ns: stub_clock_read,
    clock_boot_ns: stub_clock_read,
    clock_wall_ms: stub_clock_read,
    clock_advance_to: stub_clock_adv,
    clock_set_wall: stub_clock_wall,
    clock_wait_sleep: stub_clock_wait,
    clock_arm_channel: stub_clock_arm,
    clock_wait_idle: stub_clock_idle,
    clock_take_idle_answer: stub_clock_idle_ans,
    clock_cancel_wait: stub_clock_cancel,
    clock_withdraw: stub_clock_withdraw,
    clock_bind_telemetry: stub_clock_bind_tel,
    bind_sim_telemetry: stub_bind_tel,
    sim_telemetry_stamp: stub_tel_stamp,
    net_listen: stub_net_listen,
    net_connect: stub_net_connect,
    net_listen_with: stub_net_listen_with,
    net_connect_with: stub_net_connect_with,
    net_tcp_set_option: stub_net_tcp_set_option,
    net_tcp_quick_ack: stub_net_tcp_quick_ack,
    net_tcp_options: stub_net_tcp_options,
    net_tcp_info: stub_net_tcp_info,
    net_recv_stamped: stub_net_recv_stamped,
    net_socket_meta: stub_net_socket_meta,
    net_shared_open: stub_net_shared_open,
    net_shared_close: stub_net_shared_close,
    net_shared_pending: stub_net_shared_pending,
    net_shared_add_member: stub_net_shared_add_member,
    net_shared_credit: stub_net_shared_credit,
    net_shared_remove_member: stub_net_shared_remove_member,
    net_shared_take: stub_net_shared_take,
    net_shared_add_writer: stub_net_shared_add_writer,
    net_shared_remove_writer: stub_net_shared_remove_writer,
    net_shared_send: stub_net_shared_send,
    net_shared_writable: stub_net_shared_writable,
    net_shared_tx_stamp: stub_net_shared_tx_stamp,
    net_shared_tx_stamps_dropped: stub_net_shared_tx_stamps_dropped,
    net_accept: stub_net_accept,
    net_recv_ready: stub_net_ready,
    net_recv: stub_net_recv,
    net_send: stub_net_send,
    net_local_addr: stub_net_addr,
    net_peer_addr: stub_net_addr,
    net_resolve: stub_net_resolve,
    net_abort: stub_net_abort,
    net_release: stub_net_release,
    net_detach: stub_net_detach,
    net_attach: stub_net_attach,
    handover: |_| Err(2),
    net_control: stub_net_control,
    udp_create: stub_udp_create,
    udp_local_addr: stub_udp_addr,
    udp_send: stub_udp_send,
    udp_recv: stub_udp_recv,
    udp_abort: stub_udp_abort,
    udp_release: stub_udp_release,
    udp_detach: stub_udp_detach,
    udp_attach: stub_udp_attach,
    fs_request: stub_fs_request,
    fs_abort: stub_fs_abort,
};

#[test]
fn sim_world_run_grants_provider_vtables_and_crossed_socket_detach_attach() {
    let grants = RunGrants::default();
    assert!(grants.sim_world().is_none());
    assert!(bind_sim_world(&grants, Arc::new(12345u64)).is_ok());
    assert_eq!(
        grants
            .sim_world()
            .and_then(|w| w.downcast_ref::<u64>())
            .copied(),
        Some(12345)
    );

    let net_p = sim_world_net_provider();
    let fs_p = sim_world_fs_provider();
    assert!(hirsel_rt_host::sim_world::owns_net(&net_p));
    assert!(hirsel_rt_host::sim_world::owns_fs(&fs_p));
    assert!(!hirsel_rt_kernel::cell::owns(&net_p));
    assert!(!hirsel_rt_kernel::cell::owns(&fs_p));

    let _guard = install_sim_hooks(&TEST_HOOKS);
    assert!(sim_hooks::is_active());
    DETACHED_NET_ID.store(0, Ordering::SeqCst);
    ATTACHED_NET_ID.store(0, Ordering::SeqCst);
    ATTACHED_LOCAL_KEY.store(0, Ordering::SeqCst);

    let mut sender_files = Files::default();
    let mut receiver_files = Files::default();

    // Insert a whole plain WorldSimNet TCP socket (aligned `key & 3 == 0`) in sender_files.
    let key = SIM_NET_TAG | 4;
    let sim_id = SimObjectId(909);
    sender_files.sim_sockets.insert(key, sim_id);
    sender_files.tcp_routes.insert(
        key,
        TcpRoute {
            provider: net_p,
            origin: TcpOrigin::Listener(8080),
            ceiling: None,
        },
    );

    // Detach via the real host crossing entry point `hirsel_rt_unit_files_detach`!
    let crossing = unsafe { unit_files_detach(sender_files.handle(), &[key]) }
        .expect("whole plain WorldSimNet socket must cross cleanly");
    assert_eq!(DETACHED_NET_ID.load(Ordering::SeqCst), 909);
    assert!(sender_files.sim_sockets.is_empty());

    // Attach in receiver_files -> updates owner_unit & binds fresh aligned local key!
    let keys = unsafe { crossing.keys(receiver_files.handle()) };
    assert_eq!(keys.len(), 1);
    let recv_key = keys[0];
    assert_eq!(recv_key & 3, 0);
    assert_ne!(recv_key & SIM_NET_TAG, 0);
    assert_eq!(ATTACHED_NET_ID.load(Ordering::SeqCst), 909);
    assert_eq!(ATTACHED_LOCAL_KEY.load(Ordering::SeqCst), recv_key);
    assert_eq!(receiver_files.sim_sockets.len(), 1);
    assert!(receiver_files.tcp_routes.contains_key_pub(&recv_key));
}

unsafe extern "C" fn silent_diag(_: *mut u8, _: *const u8, _: usize) {}

fn catch_unit_socket_stop(f: impl FnOnce() + Send + 'static) -> Option<String> {
    unsafe extern "C" fn run_box(_: *mut Context, cfg: *const Config, _: *mut MainResult) -> u8 {
        // SAFETY: `cfg.state` carries a boxed `Option<Box<dyn FnOnce() + Send>>` for this run.
        let slot = unsafe { &mut *(*cfg).state.cast::<Option<Box<dyn FnOnce() + Send>>>() };
        if let Some(func) = slot.take() {
            func();
        }
        0
    }

    let mut boxed: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(f));
    let generation = Execution::contained();
    let cfg = Config {
        launch: std::ptr::null(),
        describe_output: None,
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: std::ptr::null(),
        state: (&raw mut boxed).cast(),
        diagnostic: silent_diag,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: 2,
        capabilities: std::ptr::null(),
        capabilities_len: 0,
        close_grants: None,
    };
    // SAFETY: `generation`, `cfg`, and `boxed` live for the full contained run.
    match unsafe { run_contained_worker(&generation, &cfg, run_box) } {
        Err(EndReason::RunStop(stop)) => Some(stop.as_str().to_owned()),
        _ => None,
    }
}

#[test]
fn crossed_socket_keeps_unit_socket_stop_for_split_halves_and_cell_port_sockets() {
    // 1. Split half (`key & 3 != 0`) MUST still stop with `UnitSocket`.
    let stop_split = catch_unit_socket_stop(|| {
        let mut files = Files::default();
        let half_key = (SIM_NET_TAG | 8) | 1;
        let _ = unsafe { unit_files_detach(files.handle(), &[half_key]) };
    });
    assert_eq!(stop_split.as_deref(), Some("UnitSocket"));

    // 2. TLS write half (`files.tls_writes` present) MUST still stop with `UnitSocket`.
    let stop_tls = catch_unit_socket_stop(|| {
        let mut files = Files::default();
        let key = SIM_NET_TAG | 12;
        files.sim_sockets.insert(key, SimObjectId(12));
        files.insert_tls_write_for_test(key);
        let _ = unsafe { unit_files_detach(files.handle(), &[key]) };
    });
    assert_eq!(stop_tls.as_deref(), Some("UnitSocket"));

    // 3. `Cell::Port` virtual socket MUST still stop with `UnitSocket`.
    let stop_port = catch_unit_socket_stop(|| {
        let mut files = Files::default();
        let key = 16;
        let cell_provider = crate::provide::dummy_cell_provider();
        assert!(hirsel_rt_kernel::cell::owns(&cell_provider));
        files.tcp_routes.insert(
            key,
            TcpRoute {
                provider: cell_provider,
                origin: TcpOrigin::Listener(9999),
                ceiling: None,
            },
        );
        let _ = unsafe { unit_files_detach(files.handle(), &[key]) };
    });
    assert_eq!(stop_port.as_deref(), Some("UnitSocket"));
}

#[test]
fn carrier_sim_world_udp_crosses_in_o1_and_preserves_net16_socket_charge_handover() {
    use hirsel_rt_kernel::funding::{DomainPool, Funding, charge::Charge};

    let _guard = install_sim_hooks(&TEST_HOOKS);
    DETACHED_UDP_ID.store(0, Ordering::SeqCst);
    ATTACHED_UDP_ID.store(0, Ordering::SeqCst);
    RELEASED_UDP_ID.store(0, Ordering::SeqCst);

    let pool = Arc::new(DomainPool::default());
    // SAFETY: exclusive root funding on this test thread.
    let mut root = unsafe { pool.root(1 << 20, &hirsel_rt_kernel::limit::OPERATIONS) };
    root.native();
    let bytes = 4096u64;
    let payer = unsafe { root.unit_charge(bytes).expect("admit udp charge") };
    assert_eq!(root.available(), (1 << 20) - bytes);

    let mut sender_files = Files::default();
    let mut receiver_files = Files::default();
    let sim_id = SimObjectId(515);
    let key = hirsel_rt_host::udp_net::insert_sim_world_udp_for_test(
        &mut sender_files,
        sim_id,
        Charge::new(payer, bytes),
    );
    assert_eq!(sender_files.owned_handles(), 1);

    // O(1) cross-Unit detach -> attach via `CrossedSocket` / `udp_net::Transfer`.
    let crossing = unsafe { unit_files_detach(sender_files.handle(), &[key]) }
        .expect("Carrier::SimWorld UDP socket must cross cleanly");
    assert_eq!(DETACHED_UDP_ID.load(Ordering::SeqCst), 515);
    assert_eq!(sender_files.owned_handles(), 0);

    let keys = unsafe { crossing.keys(receiver_files.handle()) };
    assert_eq!(keys, vec![key]);
    assert_eq!(ATTACHED_UDP_ID.load(Ordering::SeqCst), 515);
    assert_eq!(receiver_files.owned_handles(), 1);

    // NET-16 `SocketCharge` handover on sender's `RunGrants::udp` transfers & refunds cleanly!
    let handed = sender_files.registry.run_grants().hand_over_for_test(payer);
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].bytes(), bytes);
    root.drain();
    assert_eq!(root.available(), 1 << 20);

    // Dropping receiver_files releases the simulated UDP socket in `WorldSimUdp`.
    drop(receiver_files);
    assert_eq!(RELEASED_UDP_ID.load(Ordering::SeqCst), 515);
    Funding::unbind();
}
