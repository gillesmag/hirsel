//! Stable logical identities and zero-cost simulator hook surface.
//!
//! The identity newtypes (`SimUnitId`, `SimObjectId`, `SimClockId`, `SimEventSeq`)
//! are plain `u64` wrappers available unconditionally so runtime collections can
//! maintain deterministic ordering without pointer-address or hash-seed dependence.
//!
//! The `SimHooks` dispatch vtable is compiled only under `feature = "sim-world"`.
//! In production builds (`not(feature = "sim-world")`), every hook entry point
//! compiles away to an inline no-op with zero statics, zero branches, and zero
//! linked simulator symbols.

/// Deterministic logical identifier for a Unit within a simulated run.
/// `SimUnitId(0)` is the root Unit; each committed `spawn_unit` increments by 1.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimUnitId(pub u64);

/// Deterministic logical identifier for a cross-Unit object
/// (`Conn`, `Shared`, `Posted`, `SimSocket`, `SimUdp`, `SimFs`).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimObjectId(pub u64);

/// Deterministic logical identifier for a simulated clock within a run.
/// `SimClockId(0)` is the primary clock; each additional clock increments by 1.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimClockId(pub u64);

/// Monotonic registration sequence for deterministic ordering and simultaneous tie-breaks.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimEventSeq(pub u64);

/// Whether a crossing-point notification fires before or after the atomic transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CrossingPhase {
    Before,
    After,
}

/// World-level simulated host provider families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorldProviderKind {
    Clock,
    Net,
    Udp,
    Fs,
    Random,
}

/// Strictly ordered cross-Unit arrival lanes preserving CONC-15 / CONC-17 ordering laws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ArrivalLaneKey {
    /// Per-connection FIFO (CONC-17: items, close, and seal-answer stay FIFO per connection).
    ConnToOwner { conn: SimObjectId, owner: SimUnitId },
    /// Waiting-send settlements back to sender.
    ConnSettleToSender {
        conn: SimObjectId,
        sender: SimUnitId,
    },
    /// Helper cancellation request (at most 1).
    HelperCancel { child: SimUnitId },
    /// Helper terminal result delivery (at most 1).
    HelperEnd { child: SimUnitId, parent: SimUnitId },
    /// Cross-Unit `Shared` last-release refund to home (per-sender FIFO).
    SharedRefund { from: SimUnitId, home: SimUnitId },
    /// Connection `LastRelease` charge refund to owner.
    ConnLastRelease { conn: SimObjectId, owner: SimUnitId },
    /// Cross-Unit `Posted[T]` last-release refund to home.
    PostedRefund {
        reg: SimObjectId,
        from: SimUnitId,
        home: SimUnitId,
    },
}

impl ArrivalLaneKey {
    /// The receiving Unit whose port this arrival lane targets.
    pub const fn target_unit(self) -> SimUnitId {
        match self {
            Self::ConnToOwner { owner, .. } | Self::ConnLastRelease { owner, .. } => owner,
            Self::ConnSettleToSender { sender, .. } => sender,
            Self::HelperCancel { child } => child,
            Self::HelperEnd { parent, .. } => parent,
            Self::SharedRefund { home, .. } | Self::PostedRefund { home, .. } => home,
        }
    }
}

/// Complete catalogue of cross-Unit synchronization and scheduling points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CrossingKind {
    SpawnUnit(SimUnitId),
    UnitEnd(SimUnitId),
    UnitJoin(SimUnitId),
    UnitTryJoin(SimUnitId),
    UnitCancel(SimUnitId),
    ConnSend(SimObjectId),
    ConnTrySend(SimObjectId),
    ConnRecv(SimObjectId),
    ConnTryRecv(SimObjectId),
    ConnRecvUntil(SimObjectId),
    ConnInboxDrop(SimObjectId),
    ConnClientDrop(SimObjectId),
    /// Published register write commit.
    RegisterPublish(SimObjectId),
    /// Published register read boundary.
    RegisterRead(SimObjectId),
    /// Published register last-handle release boundary.
    RegisterLastRelease(SimObjectId),
    SharedLastRelease(SimObjectId),
    WorldProviderOp(WorldProviderKind, SimObjectId),
    /// Deterministic step-slice preemption preventing CPU-bound starvation.
    StepSlice,
    #[cfg(feature = "sim-world")]
    HandoverStep(HandoverStep),
}

/// One cross-Unit synchronization event observed by the simulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CrossingPoint {
    pub kind: CrossingKind,
    pub object: Option<SimObjectId>,
    pub phase: CrossingPhase,
}

impl CrossingPoint {
    pub const fn before(kind: CrossingKind, object: Option<SimObjectId>) -> Self {
        Self {
            kind,
            object,
            phase: CrossingPhase::Before,
        }
    }

    pub const fn after(kind: CrossingKind, object: Option<SimObjectId>) -> Self {
        Self {
            kind,
            object,
            phase: CrossingPhase::After,
        }
    }
}

#[cfg(feature = "sim-world")]
mod providers;
#[cfg(feature = "sim-world")]
pub use providers::{
    SimNetAddr, SimSharedSent, SimSharedTaken, SimSocketMeta, SimUdpCreateOpts, SimUdpRxDesc,
    SimUdpTxDesc, fs_abort, fs_request, net_abort, net_accept, net_attach, net_connect,
    net_connect_with, net_control, net_detach, net_listen, net_listen_with, net_local_addr,
    net_peer_addr, net_recv, net_recv_ready, net_recv_stamped, net_release, net_resolve, net_send,
    net_shared_add_member, net_shared_add_writer, net_shared_close, net_shared_credit,
    net_shared_open, net_shared_pending, net_shared_remove_member, net_shared_remove_writer,
    net_shared_send, net_shared_take, net_shared_tx_stamp, net_shared_tx_stamps_dropped,
    net_shared_writable, net_socket_meta, net_tcp_info, net_tcp_options, net_tcp_quick_ack,
    net_tcp_set_option, udp_abort, udp_attach, udp_create, udp_detach, udp_local_addr, udp_recv,
    udp_release, udp_send,
};

#[cfg(feature = "sim-world")]
mod active {
    use super::*;
    use crate::{
        provider::{IoError, Outcome, Request, Step},
        unit::{
            UnitKey,
            ledger::{ArrivalRef, PortRef},
        },
        units::Ready,
    };
    use std::cell::Cell;

    /// Opaque intercepted cross-Unit arrival held by `InFlightArrivals` until
    /// `SimCoordinator` chooses `SimMove::DeliverArrival(lane)`.
    pub struct SimArrival {
        port: PortRef,
        arrival: ArrivalRef,
    }

    impl SimArrival {
        pub(crate) fn new(port: PortRef, arrival: ArrivalRef) -> Self {
            Self { port, arrival }
        }

        pub(crate) fn into_arrival(self) -> ArrivalRef {
            self.arrival
        }

        /// Deliver this arrival directly into its target Unit's port.
        pub fn deliver(self) {
            self.port.publish_direct(self.arrival);
        }
    }

    /// Callbacks installed by `hirsel-rt-sim` on the single simulated worker thread.
    #[derive(Clone, Copy)]
    pub struct SimHooks {
        pub handover: fn(SimHandoverOp) -> Result<SimHandoverReply, u8>,
        pub on_crossing: fn(CrossingPoint),
        pub next_unit_id: fn() -> SimUnitId,
        pub next_object_id: fn() -> SimObjectId,
        pub next_clock_id: fn() -> SimClockId,
        pub next_event_seq: fn() -> SimEventSeq,
        pub now_world_ns: fn() -> u64,
        pub on_unit_spawned: fn(UnitKey) -> SimUnitId,
        /// A task began outside work (`tasks::Outside`) on this waiter: its
        /// completion comes from beyond the simulated world.
        pub on_outside_begin: fn(&crate::readiness::Readies),
        pub unit_id_for_key: fn(UnitKey) -> Option<SimUnitId>,
        pub current_unit_id: fn() -> Option<SimUnitId>,
        pub intra_unit_task_seed: fn() -> Option<u64>,
        pub enqueue_arrival: fn(ArrivalLaneKey, SimArrival) -> Result<(), SimArrival>,
        pub register_object: fn(usize) -> SimObjectId,
        pub object_id: fn(usize) -> SimObjectId,
        pub unregister_object: fn(usize),
        pub clock_create: fn(u64, u64, bool) -> SimClockId,
        pub clock_mono_ns: fn(SimClockId) -> u64,
        pub clock_boot_ns: fn(SimClockId) -> u64,
        pub clock_wall_ms: fn(SimClockId) -> u64,
        pub clock_advance_to: fn(SimClockId, u64, Option<u64>),
        pub clock_set_wall: fn(SimClockId, u64),
        pub clock_wait_sleep: fn(SimClockId, u64, u64, bool) -> bool,
        pub clock_arm_channel:
            fn(SimClockId, u64, bool, &crate::readiness::Readies, u64) -> Option<(u64, u64)>,
        pub clock_wait_idle: fn(SimClockId, u64, bool) -> bool,
        pub clock_take_idle_answer: fn(SimClockId, u64) -> Option<u64>,
        pub clock_cancel_wait: fn(SimClockId, u64),
        pub clock_withdraw: fn(SimClockId),
        pub clock_bind_telemetry: fn(SimClockId),
        pub bind_sim_telemetry: fn(),
        pub sim_telemetry_stamp: fn() -> Option<u64>,
        pub net_listen: fn(SimNetAddr, u16) -> Result<(SimObjectId, SimNetAddr), IoError>,
        pub net_connect: fn(SimNetAddr, bool) -> Result<(SimObjectId, SimNetAddr), IoError>,
        pub net_listen_with: fn(
            SimNetAddr,
            u16,
            hirsel_core_net::tcp_options::TcpOptions,
            Option<SimClockId>,
        ) -> Result<(SimObjectId, SimNetAddr), IoError>,
        pub net_connect_with: fn(
            SimNetAddr,
            bool,
            hirsel_core_net::tcp_options::TcpOptions,
            Option<SimClockId>,
        ) -> Result<(SimObjectId, SimNetAddr), IoError>,
        pub net_tcp_set_option:
            fn(SimObjectId, hirsel_core_net::tcp_options::TcpOptionUpdate) -> Result<(), IoError>,
        pub net_tcp_quick_ack: fn(SimObjectId) -> Result<(), IoError>,
        pub net_tcp_options:
            fn(SimObjectId) -> Result<hirsel_core_net::tcp_options::TcpEffectiveOptions, IoError>,
        pub net_tcp_info: fn(SimObjectId) -> Result<hirsel_core_net::tcp_options::TcpInfo, IoError>,
        pub net_recv_stamped:
            fn(
                SimObjectId,
                &mut [u8],
                u64,
            )
                -> Result<Option<(usize, Option<hirsel_core_net::tcp_options::RxStamp>)>, IoError>,
        pub net_socket_meta: fn(SimObjectId) -> Option<SimSocketMeta>,
        pub net_shared_open: fn(&crate::readiness::Readies) -> SimObjectId,
        pub net_shared_close: fn(SimObjectId),
        pub net_shared_pending: fn(SimObjectId) -> bool,
        pub net_shared_add_member:
            fn(SimObjectId, SimObjectId, u64, Option<u64>) -> Result<(), IoError>,
        pub net_shared_credit: fn(SimObjectId, u64, u64),
        pub net_shared_remove_member: fn(SimObjectId, SimObjectId, u64),
        pub net_shared_take: fn(SimObjectId, &mut [u8], bool) -> Option<SimSharedTaken>,
        pub net_shared_add_writer: fn(SimObjectId, SimObjectId, u64) -> Result<bool, IoError>,
        pub net_shared_remove_writer: fn(SimObjectId, SimObjectId, u64),
        pub net_shared_send: fn(SimObjectId, SimObjectId, u64, &[u8], &[u8], bool) -> SimSharedSent,
        pub net_shared_writable: fn(SimObjectId) -> Option<u64>,
        pub net_shared_tx_stamp: fn(SimObjectId) -> Option<hirsel_core_net::tcp_options::TxStamp>,
        pub net_shared_tx_stamps_dropped: fn(SimObjectId) -> u64,
        pub net_accept: fn(SimObjectId, u64) -> Result<Option<(SimObjectId, SimNetAddr)>, IoError>,
        pub net_recv_ready: fn(SimObjectId, u64) -> Result<bool, IoError>,
        pub net_recv: fn(SimObjectId, &mut [u8], u64) -> Result<Option<usize>, IoError>,
        pub net_send: fn(SimObjectId, &[u8], &[u8], u64) -> Result<Option<usize>, IoError>,
        pub net_local_addr: fn(SimObjectId) -> Result<SimNetAddr, IoError>,
        pub net_peer_addr: fn(SimObjectId) -> Result<SimNetAddr, IoError>,
        pub net_resolve: fn(&str, usize) -> Result<Vec<SimNetAddr>, IoError>,
        pub net_abort: fn(SimObjectId, u64),
        pub net_release: fn(SimObjectId, u8),
        pub net_detach: fn(SimObjectId),
        pub net_attach: fn(SimObjectId, u64) -> Ready,
        pub net_control: fn(&str, &str) -> Result<bool, IoError>,
        pub udp_create: fn(SimUdpCreateOpts) -> Result<(Vec<SimObjectId>, SimNetAddr), IoError>,
        pub udp_local_addr: fn(SimObjectId) -> Result<SimNetAddr, IoError>,
        pub udp_send: fn(SimObjectId, &[u8], &[SimUdpTxDesc]) -> Result<usize, IoError>,
        pub udp_recv: fn(
            SimObjectId,
            &mut [u8],
            usize,
            bool,
            u64,
        ) -> Result<Option<(usize, Vec<SimUdpRxDesc>)>, IoError>,
        pub udp_abort: fn(SimObjectId, u64),
        pub udp_release: fn(SimObjectId),
        pub udp_detach: fn(SimObjectId),
        pub udp_attach: fn(SimObjectId),
        pub fs_request: fn(*mut Request, u64) -> Step,
        pub fs_abort: fn(*mut Request, u64, u8) -> Outcome,
    }

    thread_local! {
        static SIM_HOOKS: Cell<Option<&'static SimHooks>> = const { Cell::new(None) };
    }

    /// Restores the previously installed `SimHooks` when dropped.
    pub struct SimHooksGuard {
        previous: Option<&'static SimHooks>,
    }

    impl Drop for SimHooksGuard {
        fn drop(&mut self) {
            SIM_HOOKS.set(self.previous);
        }
    }

    /// Install `hooks` on the current thread until the returned guard is dropped.
    pub fn install_sim_hooks(hooks: &'static SimHooks) -> SimHooksGuard {
        let previous = SIM_HOOKS.replace(Some(hooks));
        SimHooksGuard { previous }
    }

    #[inline(always)]
    pub(super) fn current_hooks() -> Option<&'static SimHooks> {
        SIM_HOOKS.get()
    }

    #[inline(always)]
    pub fn is_active() -> bool {
        SIM_HOOKS.get().is_some()
    }

    #[inline(always)]
    pub fn on_crossing(point: CrossingPoint) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.on_crossing)(point);
        }
    }

    #[inline(always)]
    pub fn on_register_new(root_addr: usize) -> SimObjectId {
        register_object(root_addr).unwrap_or_default()
    }

    #[inline(always)]
    pub fn on_register_publish(reg_id: SimObjectId, phase: CrossingPhase) {
        on_crossing(CrossingPoint {
            kind: CrossingKind::RegisterPublish(reg_id),
            object: Some(reg_id),
            phase,
        });
    }

    #[inline(always)]
    pub fn on_register_read(reg_id: SimObjectId, phase: CrossingPhase) {
        on_crossing(CrossingPoint {
            kind: CrossingKind::RegisterRead(reg_id),
            object: Some(reg_id),
            phase,
        });
    }

    #[inline(always)]
    pub fn on_register_last_release(reg_id: SimObjectId, phase: CrossingPhase) {
        on_crossing(CrossingPoint {
            kind: CrossingKind::RegisterLastRelease(reg_id),
            object: Some(reg_id),
            phase,
        });
    }

    #[inline(always)]
    pub fn on_step_slice() {
        on_crossing(CrossingPoint::after(CrossingKind::StepSlice, None));
    }

    #[inline(always)]
    pub fn alloc_unit_id() -> Option<SimUnitId> {
        SIM_HOOKS.get().map(|hooks| (hooks.next_unit_id)())
    }

    #[inline(always)]
    pub fn alloc_object_id() -> Option<SimObjectId> {
        SIM_HOOKS.get().map(|hooks| (hooks.next_object_id)())
    }

    #[inline(always)]
    pub fn alloc_clock_id() -> Option<SimClockId> {
        SIM_HOOKS.get().map(|hooks| (hooks.next_clock_id)())
    }

    #[inline(always)]
    pub fn alloc_event_seq() -> Option<SimEventSeq> {
        SIM_HOOKS.get().map(|hooks| (hooks.next_event_seq)())
    }

    #[inline(always)]
    pub fn now_world_ns() -> Option<u64> {
        SIM_HOOKS.get().map(|hooks| (hooks.now_world_ns)())
    }

    #[inline(always)]
    pub fn on_unit_spawned(key: UnitKey) -> Option<SimUnitId> {
        SIM_HOOKS.get().map(|hooks| (hooks.on_unit_spawned)(key))
    }

    #[inline(always)]
    pub fn on_outside_begin(readies: &crate::readiness::Readies) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.on_outside_begin)(readies);
        }
    }

    #[inline(always)]
    pub fn unit_id_for_key(key: UnitKey) -> Option<SimUnitId> {
        SIM_HOOKS
            .get()
            .and_then(|hooks| (hooks.unit_id_for_key)(key))
    }

    #[inline(always)]
    pub fn current_unit_id() -> Option<SimUnitId> {
        SIM_HOOKS.get().and_then(|hooks| (hooks.current_unit_id)())
    }

    #[inline(always)]
    pub fn intra_unit_task_seed() -> Option<u64> {
        SIM_HOOKS
            .get()
            .and_then(|hooks| (hooks.intra_unit_task_seed)())
    }

    #[inline(always)]
    pub fn enqueue_arrival(lane: ArrivalLaneKey, arrival: SimArrival) -> Result<(), SimArrival> {
        match SIM_HOOKS.get() {
            Some(hooks) => (hooks.enqueue_arrival)(lane, arrival),
            None => Err(arrival),
        }
    }

    #[inline(always)]
    pub fn register_object(addr: usize) -> Option<SimObjectId> {
        SIM_HOOKS.get().map(|hooks| (hooks.register_object)(addr))
    }

    #[inline(always)]
    pub fn object_id(addr: usize) -> Option<SimObjectId> {
        SIM_HOOKS.get().map(|hooks| (hooks.object_id)(addr))
    }

    #[inline(always)]
    pub fn unregister_object(addr: usize) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.unregister_object)(addr);
        }
    }

    #[inline(always)]
    pub fn clock_create(start_mono_ns: u64, start_wall_ms: u64, auto_advance: bool) -> SimClockId {
        SIM_HOOKS.get().map_or(SimClockId(0), |hooks| {
            (hooks.clock_create)(start_mono_ns, start_wall_ms, auto_advance)
        })
    }

    #[inline(always)]
    pub fn clock_mono_ns(clock: SimClockId) -> u64 {
        SIM_HOOKS
            .get()
            .map_or(0, |hooks| (hooks.clock_mono_ns)(clock))
    }

    #[inline(always)]
    pub fn clock_boot_ns(clock: SimClockId) -> u64 {
        SIM_HOOKS
            .get()
            .map_or(0, |hooks| (hooks.clock_boot_ns)(clock))
    }

    #[inline(always)]
    pub fn clock_wall_ms(clock: SimClockId) -> u64 {
        SIM_HOOKS
            .get()
            .map_or(0, |hooks| (hooks.clock_wall_ms)(clock))
    }

    #[inline(always)]
    pub fn clock_advance_to(clock: SimClockId, mono_ns: u64, boot_ns: Option<u64>) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.clock_advance_to)(clock, mono_ns, boot_ns);
        }
    }

    #[inline(always)]
    pub fn clock_set_wall(clock: SimClockId, wall_ms: u64) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.clock_set_wall)(clock, wall_ms);
        }
    }

    #[inline(always)]
    pub fn clock_wait_sleep(clock: SimClockId, deadline: u64, token: u64, wall: bool) -> bool {
        SIM_HOOKS
            .get()
            .is_some_and(|hooks| (hooks.clock_wait_sleep)(clock, deadline, token, wall))
    }

    #[inline(always)]
    pub fn clock_arm_channel(
        clock: SimClockId,
        deadline_ns: u64,
        observed: bool,
        readies: &crate::readiness::Readies,
        token: u64,
    ) -> Option<(u64, u64)> {
        SIM_HOOKS.get().and_then(|hooks| {
            (hooks.clock_arm_channel)(clock, deadline_ns, observed, readies, token)
        })
    }

    #[inline(always)]
    pub fn clock_wait_idle(clock: SimClockId, token: u64, armed_only: bool) -> bool {
        SIM_HOOKS
            .get()
            .is_some_and(|hooks| (hooks.clock_wait_idle)(clock, token, armed_only))
    }

    #[inline(always)]
    pub fn clock_take_idle_answer(clock: SimClockId, token: u64) -> Option<u64> {
        SIM_HOOKS
            .get()
            .and_then(|hooks| (hooks.clock_take_idle_answer)(clock, token))
    }

    #[inline(always)]
    pub fn clock_cancel_wait(clock: SimClockId, token: u64) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.clock_cancel_wait)(clock, token);
        }
    }

    #[inline(always)]
    pub fn clock_withdraw(clock: SimClockId) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.clock_withdraw)(clock);
        }
    }

    #[inline(always)]
    pub fn clock_bind_telemetry(clock: SimClockId) {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.clock_bind_telemetry)(clock);
        }
    }

    #[inline(always)]
    pub fn bind_sim_telemetry() {
        if let Some(hooks) = SIM_HOOKS.get() {
            (hooks.bind_sim_telemetry)();
        }
    }

    #[inline(always)]
    pub fn sim_telemetry_stamp() -> Option<u64> {
        SIM_HOOKS
            .get()
            .and_then(|hooks| (hooks.sim_telemetry_stamp)())
    }
}

#[cfg(feature = "sim-world")]
pub use active::{
    SimArrival, SimHooks, SimHooksGuard, alloc_clock_id, alloc_event_seq, alloc_object_id,
    alloc_unit_id, bind_sim_telemetry, clock_advance_to, clock_arm_channel, clock_bind_telemetry,
    clock_boot_ns, clock_cancel_wait, clock_create, clock_mono_ns, clock_set_wall,
    clock_take_idle_answer, clock_wait_idle, clock_wait_sleep, clock_wall_ms, clock_withdraw,
    current_unit_id, enqueue_arrival, install_sim_hooks, intra_unit_task_seed, is_active,
    now_world_ns, object_id, on_crossing, on_outside_begin, on_register_last_release,
    on_register_new, on_register_publish, on_register_read, on_step_slice, on_unit_spawned,
    register_object, sim_telemetry_stamp, unit_id_for_key, unregister_object,
};

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn is_active() -> bool {
    false
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_crossing(_point: CrossingPoint) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn on_register_new(_root_addr: usize) -> SimObjectId {
    SimObjectId(0)
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_register_publish(_reg_id: SimObjectId, _phase: CrossingPhase) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_register_read(_reg_id: SimObjectId, _phase: CrossingPhase) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_register_last_release(_reg_id: SimObjectId, _phase: CrossingPhase) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_step_slice() {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn on_outside_begin(_readies: &crate::readiness::Readies) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn alloc_unit_id() -> Option<SimUnitId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn alloc_object_id() -> Option<SimObjectId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn alloc_clock_id() -> Option<SimClockId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn alloc_event_seq() -> Option<SimEventSeq> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn now_world_ns() -> Option<u64> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn current_unit_id() -> Option<SimUnitId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn intra_unit_task_seed() -> Option<u64> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn register_object(_addr: usize) -> Option<SimObjectId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn object_id(_addr: usize) -> Option<SimObjectId> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn unregister_object(_addr: usize) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_create(
    _start_mono_ns: u64,
    _start_wall_ms: u64,
    _auto_advance: bool,
) -> SimClockId {
    SimClockId(0)
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_mono_ns(_clock: SimClockId) -> u64 {
    0
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_boot_ns(_clock: SimClockId) -> u64 {
    0
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_wall_ms(_clock: SimClockId) -> u64 {
    0
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn clock_advance_to(_clock: SimClockId, _mono_ns: u64, _boot_ns: Option<u64>) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn clock_set_wall(_clock: SimClockId, _wall_ms: u64) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_wait_sleep(
    _clock: SimClockId,
    _deadline: u64,
    _token: u64,
    _wall: bool,
) -> bool {
    false
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_arm_channel(
    _clock: SimClockId,
    _deadline_ns: u64,
    _observed: bool,
    _readies: &crate::readiness::Readies,
    _token: u64,
) -> Option<(u64, u64)> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_wait_idle(_clock: SimClockId, _token: u64, _armed_only: bool) -> bool {
    false
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn clock_take_idle_answer(_clock: SimClockId, _token: u64) -> Option<u64> {
    None
}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn clock_cancel_wait(_clock: SimClockId, _token: u64) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn clock_withdraw(_clock: SimClockId) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn clock_bind_telemetry(_clock: SimClockId) {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub fn bind_sim_telemetry() {}

#[cfg(not(feature = "sim-world"))]
#[inline(always)]
pub const fn sim_telemetry_stamp() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_hooks_are_no_ops() {
        assert!(!is_active());
        assert_eq!(alloc_unit_id(), None);
        assert_eq!(alloc_object_id(), None);
        assert_eq!(alloc_clock_id(), None);
        assert_eq!(alloc_event_seq(), None);
        assert_eq!(now_world_ns(), None);
        assert_eq!(on_register_new(0x1000), SimObjectId(0));
        on_register_publish(SimObjectId(1), CrossingPhase::Before);
        on_register_publish(SimObjectId(1), CrossingPhase::After);
        on_register_read(SimObjectId(1), CrossingPhase::Before);
        on_register_read(SimObjectId(1), CrossingPhase::After);
        on_register_last_release(SimObjectId(1), CrossingPhase::Before);
        on_register_last_release(SimObjectId(1), CrossingPhase::After);
        on_step_slice();
        assert_eq!(sim_telemetry_stamp(), None);
    }

    #[test]
    fn logical_ids_sort_canonically() {
        let mut units = [SimUnitId(3), SimUnitId(0), SimUnitId(2), SimUnitId(1)];
        units.sort();
        assert_eq!(
            units,
            [SimUnitId(0), SimUnitId(1), SimUnitId(2), SimUnitId(3)]
        );

        let mut objects = [SimObjectId(9), SimObjectId(2), SimObjectId(5)];
        objects.sort();
        assert_eq!(objects, [SimObjectId(2), SimObjectId(5), SimObjectId(9)]);

        let mut clocks = [SimClockId(4), SimClockId(0), SimClockId(1)];
        clocks.sort();
        assert_eq!(clocks, [SimClockId(0), SimClockId(1), SimClockId(4)]);

        let mut seqs = [SimEventSeq(10), SimEventSeq(0), SimEventSeq(3)];
        seqs.sort();
        assert_eq!(seqs, [SimEventSeq(0), SimEventSeq(3), SimEventSeq(10)]);
    }
}

#[cfg(feature = "sim-world")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HandoverStep {
    HelloExchanged,
    RequestDelivered,
    OfferPreflight,
    OfferEscrowed,
    DeliverReady,
    PreparedAck,
    CommitSent,
    FencedOrReaped,
    ActivateSent,
    AbortSent,
    ReapStarted,
    OldExited,
}

#[cfg(feature = "sim-world")]
#[derive(Clone, Debug)]
pub struct SimHandoverItem {
    pub socket: SimObjectId,
    pub key: u64,
    pub origin: hirsel_core_net::handover_wire::Origin,
    pub local: std::net::SocketAddr,
    pub peer: Option<std::net::SocketAddr>,
    pub state: Vec<u8>,
}

#[cfg(feature = "sim-world")]
pub enum SimHandoverOp {
    Bind(u64, SimObjectId),
    Unbind(SimObjectId),
    Hello,
    Request,
    Begin(u64),
    Stage(u64, SimHandoverItem),
    Preflight(u64),
    Offer(u64),
    Fenced(u64),
    Decline(u64),
    CancelClaim,
    Claim {
        rules: Vec<hirsel_core_net::Rule>,
        ceiling: Option<hirsel_core_net::tcp_options::SocketCeiling>,
        clock: Option<SimClockId>,
    },
    Meta(usize),
    Adopt(usize, u64),
    Prepared(u64),
    Reject(u64),
}

#[cfg(feature = "sim-world")]
pub enum SimHandoverReply {
    Done,
    Request(u64),
    Claim(u64, usize),
    Item(SimHandoverItem),
    Withdraw(Vec<(u64, SimObjectId)>),
    Attach(Vec<(u64, SimObjectId, crate::units::Ready)>, Option<u8>),
    Rollback(u8),
}

#[cfg(feature = "sim-world")]
pub fn handover(op: SimHandoverOp) -> Result<SimHandoverReply, u8> {
    (active::current_hooks().ok_or(2u8)?.handover)(op)
}

/// Park a synchronous guest broker call on its Unit stack, just as a crossing
/// yield does. The next Unit must never inherit the suspended task's funding.
#[cfg(feature = "sim-world")]
pub fn park_handover(deadline: Option<u64>) {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        crate::tasks::leave_task_tls_for_sim();
        crate::funding::Funding::unbind();
    }
    crate::units::sim::park_current_turn(deadline);
    if !task.is_null() {
        // SAFETY: this turn resumes on the same stack with the task still pinned.
        unsafe { crate::tasks::resume_task_tls_for_sim(task) };
    }
}
