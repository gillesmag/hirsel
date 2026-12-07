pub use hirsel_core_ids::launch::GRANT_NAMES;

/// Deterministic virtual `Clock` bound at a test entry (CA-verification V4 Tier 1).
/// Starts at `(start_mono_ns, start_wall_ms)` and auto-advances to the earliest
/// pending timer when the run is idle, matching `std.sim.world`.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimClock {
    pub start_mono_ns: u64,
    pub start_wall_ms: u64,
}

/// Deterministic virtual `Random` bound at a test entry (CA-verification V4 Tier 1).
/// Seeded per parameter from `H("hirsel.test-sim-rand.v1", [seed_le, param_ordinal])`.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimRandom;

/// Deterministic in-memory `Telemetry` sink bound at a test entry (CA-verification V4
/// Tier 2). Records land in a process-private ring no one drains, stamped from the
/// test's first `SimClock` parameter (0 when it takes none), never from the host clock.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimTelemetry;

/// Deterministic test-entry provider bindings (CA-verification V4).
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimProviders {
    pub clock: Option<SimClock>,
    pub random: Option<SimRandom>,
    pub telemetry: Option<SimTelemetry>,
}

impl SimProviders {
    pub const fn is_empty(&self) -> bool {
        self.clock.is_none() && self.random.is_none() && self.telemetry.is_none()
    }
}

/// Runtime CAP-4 kind numbers. Args is always supplied by the process constructor, and
/// so is TelemetrySource, which only the Telemetry Unit's entry may declare (CAP-11).
pub fn kind(name: &str) -> Option<u8> {
    GRANT_NAMES
        .iter()
        .position(|kind| *kind == name)
        .map(|i| i as u8)
}

/// The CAP-4 kind of an entry parameter's type path. The Place class grants
/// are declared in core's `places` module; every other grant is in the prelude.
pub fn kind_of_type(ty: &str) -> Option<u8> {
    match ty {
        "core@1/places/Places" => kind("Places"),
        "core@1/places/Seed" => kind("Seed"),
        _ => ty.strip_prefix("core@1/core/").and_then(kind),
    }
}
