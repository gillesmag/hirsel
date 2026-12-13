pub use hirsel_core_ids::launch::GRANT_NAMES;

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimClock {
    pub start_mono_ns: u64,
    pub start_wall_ms: u64,
}

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimRandom;

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimTelemetry;

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimNet;

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimFs;

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SimProviders {
    pub clock: Option<SimClock>,
    pub random: Option<SimRandom>,
    pub telemetry: Option<SimTelemetry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<SimNet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs: Option<SimFs>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sim_world: bool,
}

impl SimProviders {
    pub const fn is_empty(&self) -> bool {
        self.clock.is_none()
            && self.random.is_none()
            && self.telemetry.is_none()
            && self.net.is_none()
            && self.fs.is_none()
            && !self.sim_world
    }
}

pub fn kind(name: &str) -> Option<u8> {
    GRANT_NAMES
        .iter()
        .position(|kind| *kind == name)
        .map(|i| i as u8)
}

pub fn kind_of_type(ty: &str) -> Option<u8> {
    match ty {
        "core@1/places/Hub" => kind("Hub"),
        "core@1/places/ChildCall" => kind("ChildCall"),
        "core@1/places/Places" => kind("Places"),
        "core@1/places/Seed" => kind("Seed"),
        _ => ty.strip_prefix("core@1/core/").and_then(kind),
    }
}
