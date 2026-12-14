//! Test-only cross-Unit deterministic simulation runtime.
//!
//! This crate is never linked into production Hirsel binaries. Production
//! builds compile `hirsel-rt-kernel` without `feature = "sim-world"`, leaving
//! all simulator hook entry points as zero-cost inline no-ops.
#![deny(clippy::disallowed_methods)]

#[cfg(test)]
hirsel_guard::install!();

pub mod allowances;
pub mod arrivals;
pub mod chooser;
pub mod clock;
#[cfg(test)]
mod clock_tests;
pub mod coordinator;
pub mod fs;
#[cfg(test)]
mod fs_tests;
pub mod handover;
pub mod hooks;
pub mod net;
#[cfg(test)]
mod p3_net_tests;
#[cfg(test)]
mod posted_tests;
pub mod profile;
#[cfg(test)]
mod refund_tests;
#[cfg(test)]
mod sim_tests;
pub mod trace;
pub mod udp;
#[cfg(test)]
mod world_providers_tests;

pub use allowances::{SimAllowances, SimOsProfile};
pub use arrivals::{ArrivalLaneKey, HeldArrival, InFlightArrivals};
pub use chooser::{ChoiceContext, SimChooser, SimScript};
pub use clock::{
    ClockIdleWaiter, ClockPause, ClockStep, ClockTimerEntry, DueEvent, EventDomain, ImmediateWake,
    MAX_RATE_PPM, PPM, ScheduledWorldEvent, SimClockConfig, SimClockState, SimWorld,
    WallTimerEntry, WokenIdleWaiter, WorldEventKey, WorldSimClock,
};
pub use coordinator::{
    CrossingRecord, ParkReason, QuiescenceStep, SimCoordinator, SimMove, SimUnitEntry, UnitSimState,
};
pub use fs::{
    SIM_SECTOR_BYTES, SimFsFault, SimFsImage, SimFsIoEvent, SimFsOutcome, SimFsReceipt,
    SimFsScheduledOp, SimFsTear, SimFsWriteFaults, SimInode, SimInodeVersion, SimMountId,
    SimNameChange, SimPendingWrite, SimSectorImage, WorldSimFs,
};
pub use hirsel_rt_kernel::sim_hooks::{
    CrossingKind, CrossingPhase, CrossingPoint, SimClockId, SimEventSeq, SimNetAddr, SimObjectId,
    SimUdpCreateOpts, SimUdpRxDesc, SimUdpTxDesc, SimUnitId, WorldProviderKind,
};
pub use hooks::{
    SimHookCounters, SimRunOutcome, SimRunResult, SimSession, launch_sim, launch_sim_jobs,
    launch_sim_with, with_active_world,
};
pub use net::{
    NET_ERR_DENIED, NET_ERR_EINVAL, NET_ERR_EXHAUSTED, NET_ERR_IN_USE, NET_ERR_OPTION_UNSUPPORTED,
    NET_ERR_REFUSED, NET_ERR_RESET, NET_ERR_TIMED_OUT, SimDeadlineArm, SimDeadlineCancel,
    SimDeadlineKind, SimFlight, SimNetConfig, SimNetOwner, SimNetWaiter, SimNetWake, SimPartition,
    SimSocketId, SimTcpEndpoint, SimTcpListener, SimTcpOptions, SimTcpStream, SimTlsFailure,
    SimTlsHandshake, SimTlsHello, SimTxStampEvent, WorldSimNet, phc_ns,
};
pub use profile::{
    DOMAIN_CLOCK_SKEW, DOMAIN_FS, DOMAIN_NET, DOMAIN_PHC, DOMAIN_PROFILE, DOMAIN_UDP,
    DOMAIN_UNIT_SCHED, DOMAIN_UNIT_TASKS, SimProfile, SimStrategy, SkewMode, derive_seed,
    derive_stream,
};
pub use trace::{
    RecordedChoice, SimDeadlock, SimDeadlockUnit, SimDecision, SimOutsideWait, SimTraceRecorder,
};
pub use udp::{
    SimUdpBinding, SimUdpCapture, SimUdpCaptureRecord, SimUdpConfig, SimUdpDatagram,
    SimUdpEndpoint, SimUdpFlight, SimUdpFlightItem, SimUdpImpairment, SimUdpLink, SimUdpLinkStats,
    SimUdpLoss, SimUdpOwner, SimUdpSteer, SimUdpWake, WorldSimUdp, steer_member,
};
