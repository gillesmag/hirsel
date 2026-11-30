//! What a unit's spawn names: the helper's code and both crossings.
use crate::tasks::layout::{Body, TaskLayout, ValueLayout};
use crate::unit::cross::Cross;

/// The link's static row for one spawnable `(X, R)`: what a spawn passes
/// and what the link's spawn table holds for each spawnable function, so a
/// replay can start a helper from its entry identity alone. `adapter` is the
/// code word the bridge reads from the packed input's first word.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpawnEntry {
    pub bridge: Body,
    pub adapter: u64,
    pub layout: TaskLayout,
    pub x: Cross,
    pub r: Cross,
}

impl SpawnEntry {
    /// The same bridge, layout and descriptors; the adapter is the spawn
    /// site's and may be any site's for the same `(X, R)`.
    pub fn same(&self, other: &SpawnEntry) -> bool {
        let l = |v: &ValueLayout| (v.bytes, v.align, v.logical, v.clean.map(|c| c as usize));
        std::ptr::fn_addr_eq(self.bridge, other.bridge)
            && l(&self.layout.input) == l(&other.layout.input)
            && l(&self.layout.result) == l(&other.layout.result)
            && self.x.same(&other.x)
            && self.r.same(&other.r)
    }
}

/// A helper stream ready to replay: its tape, its code, its wrapped input
/// packed as a spawn packs it, its limit and its step bound.
#[cfg(feature = "record")]
pub struct Ready {
    pub helper: Box<dyn crate::recording::units::Helper>,
    pub entry: SpawnEntry,
    pub data: Vec<u8>,
    pub n: u64,
    pub steps: Option<u64>,
}

#[cfg(feature = "record")]
unsafe extern "Rust" {
    /// Start the recording of a helper that the running task spawns: `input`
    /// is its wrapped input (`f` and `x`) as `spawned.x` describes it. None
    /// when the task's unit is not recording.
    /// # Safety
    /// `context` is the spawner's, and `input` holds its initialized input.
    #[link_name = "hirsel_rt_helper_record"]
    pub unsafe fn record(
        context: *const crate::Context,
        n: u64,
        steps: Option<u64>,
        input: *const u8,
        spawned: &SpawnEntry,
        sockets: Option<&crate::unit::sockets::CrossingSockets>,
    ) -> Option<Box<dyn crate::recording::units::Helper>>;
    /// A replayed spawn's `UNIT_SPAWN` arguments, as a recorded spawn writes
    /// them, or why this build does not replay the spawn.
    /// # Safety
    /// As for `record`.
    #[link_name = "hirsel_rt_helper_replay_args"]
    pub unsafe fn replay_args(
        context: *const crate::Context,
        n: u64,
        steps: Option<u64>,
        input: *const u8,
        spawned: &SpawnEntry,
        sockets: Option<&crate::unit::sockets::CrossingSockets>,
    ) -> Result<Vec<u8>, &'static str>;
}
