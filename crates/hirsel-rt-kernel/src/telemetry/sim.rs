//! A test entry's `SimTelemetry` stamps (CA-verification V4 Tier 2).
use super::Region;
use std::sync::OnceLock;

/// The stamp source of a test entry's `SimTelemetry`, replacing the host clock for
/// every stamp this process takes.
static STAMP: OnceLock<fn() -> u64> = OnceLock::new();

/// Bind this process's telemetry to a test entry's `SimTelemetry`: every stamp reads
/// `stamp` instead of the host clock. Records go to the region the launcher gave, and
/// without one they are discarded, as an unbound sink's are. Idempotent.
pub fn bind_sim(stamp: fn() -> u64) {
    let _ = STAMP.set(stamp);
}

/// Every stamp's source: a bound `SimTelemetry`'s, else the host clock.
pub(super) fn now() -> u64 {
    STAMP
        .get()
        .map_or_else(crate::tasks::clock::monotonic_ns, |stamp| stamp())
}

/// The process's sink region, as the sink rows write it.
pub fn process_region() -> Option<Region<'static>> {
    super::region()
}
