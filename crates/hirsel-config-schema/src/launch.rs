//! Launch settings bind before building an artifact or starting a child.

mod assignments;
mod handover;
pub use assignments::{Assignments, merge};
pub use handover::HandoverLimits;

#[derive(Clone, Copy)]
pub struct Number {
    pub key: &'static str,
    unit: &'static str,
    min: u64,
    max: u64,
    pub default: Option<u64>,
    omitted: &'static str,
    effect: &'static str,
}

impl Number {
    pub fn check(&self, value: u64) -> Result<u64, String> {
        if (self.min..=self.max).contains(&value) {
            Ok(value)
        } else {
            Err(format!(
                "{}: {value} is outside {} through {}",
                self.key, self.min, self.max
            ))
        }
    }

    pub fn parse(&self, text: &str) -> Result<u64, String> {
        self.check(
            text.parse()
                .map_err(|_| format!("{} requires a u64 in {}", self.key, self.unit))?,
        )
    }
}

const ROOT_MIN: u64 = 288;
const TIME_MS_MAX: u64 = u64::MAX / 1_000_000;
pub const DEVELOPMENT_ROOT: u64 = 64 * 1024 * 1024;
pub const DEFAULT_NATIVE_INSTANCE_LIMIT: u32 = 65_536;
pub const DEV_PLACE_ROOT: u64 = 1536 * 1024 * 1024;
pub const TEST_DEFAULT_ROOT: u64 = 64 * 1024 * 1024;
pub const PLACE_DEFAULT_BYTES: u64 = 16 * 1024 * 1024;
pub const PLACE_TIMEOUT_MS: u64 = 10_000;
pub const CALL_TIMEOUT_MS: u64 = 10_000;
const TIME_S_MAX: u64 = u64::MAX / 1_000_000_000;

pub const BUILD_ROOT: Number = Number {
    key: "build.root_limit",
    unit: "bytes",
    min: ROOT_MIN,
    max: u64::MAX,
    default: Some(DEVELOPMENT_ROOT),
    omitted: "Required for release builds.",
    effect: "Sets the executable's root allowance. The limit contributes to its identity. A managed Store writer funds its archive worker from this allowance.",
};
pub const NATIVE_INSTANCE_LIMIT: Number = Number {
    key: "build.native.instance_limit",
    unit: "instances",
    min: 1,
    max: u32::MAX as u64,
    default: Some(DEFAULT_NATIVE_INSTANCE_LIMIT as u64),
    omitted: "",
    effect: "Bounds the number of reached instances in one source-native entry walk. Applies to build, run, native test, source tape replay and debug bundle. Recursive instantiation has its own bound.",
};
pub fn native_instance_limit(assignments: &mut Assignments) -> Result<usize, String> {
    Ok(assignments
        .number(NATIVE_INSTANCE_LIMIT)?
        .unwrap_or(u64::from(DEFAULT_NATIVE_INSTANCE_LIMIT)) as usize)
}
pub const STACK_RESERVE: Number = Number {
    key: "build.stack.reserve_bytes",
    unit: "bytes",
    min: hirsel_core_layout::stack::RESERVATION_FLOOR,
    max: isize::MAX as u64,
    default: Some(hirsel_core_layout::stack::RESERVATION),
    omitted: "",
    effect: "Sets the virtual size of each task stack above its guard page. A value that is not a whole number of target pages refuses the build. The minimum holds FAIL-17's allowance, cleanup margin, two frames at the ceiling and the engine's calls. Each mapped stack counts against `RLIMIT_AS`, so the address-space limit divided by this value bounds the concurrent task stacks. The value contributes to the executable's identity.",
};
pub const BUILD_WORKERS: Number = Number {
    key: "build.workers",
    unit: "workers",
    min: 1,
    max: 1024,
    default: None,
    omitted: "Defaults to max(1, C - P), where C is the CPUs the process may run on when it starts and P is the pinned foreign interfaces in its reach.",
    effect: "Sets the worker count of a standalone executable's unit pool. Absent from the executable's identity, the recipe and every pass key. Recipes and embedded images ignore the manifest's worker count and refuse explicit assignments. Place launches use their host's worker settings.",
};
/// The task stack reserve a build of a target whose pages are `page` bytes maps.
pub fn stack_reserve(value: Option<u64>, page: u64) -> Result<u64, String> {
    let bytes = STACK_RESERVE.check(value.or(STACK_RESERVE.default).unwrap())?;
    if !hirsel_core_layout::stack::admits_reservation(bytes, page) {
        return Err(format!(
            "{}: {bytes} is not a whole number of {page}-byte target pages",
            STACK_RESERVE.key
        ));
    }
    Ok(bytes)
}
pub const TEST_ROOT: Number = Number {
    key: "tests.root_limit",
    unit: "bytes",
    min: ROOT_MIN,
    max: u64::MAX,
    default: Some(TEST_DEFAULT_ROOT),
    omitted: "Required for an ad hoc test run.",
    effect: "Sets the default root allowance of each isolated test child.",
};
pub const TEST_RUN_ROOT: Number = Number {
    key: "tests.runs.root_limit",
    default: None,
    omitted: "Inherits the suite's `tests.root_limit`.",
    effect: "Sets the root allowance for this named test alone.",
    ..TEST_ROOT
};
pub const PLACE_BYTES: Number = Number {
    key: "place.n_place",
    unit: "bytes",
    min: 1,
    max: usize::MAX as u64 - 1,
    default: Some(PLACE_DEFAULT_BYTES),
    omitted: "",
    effect: "Sets the registration allowance used by Describe, install and serving. In a release it contributes to the recipe identity and must fit the root allowance.",
};
pub const PLACE_TIMEOUT: Number = Number {
    key: "build.place_timeout_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_MS_MAX,
    default: Some(PLACE_TIMEOUT_MS),
    omitted: "",
    effect: "Bounds the local Describe child. Expiry kills and reaps the child before returning.",
};
pub const CALL_TIMEOUT: Number = Number {
    key: "cli.call_timeout_ms",
    default: Some(CALL_TIMEOUT_MS),
    effect: "Bounds the CLI's connection and call. A timeout after a possible send leaves the remote outcome unknown.",
    ..PLACE_TIMEOUT
};
pub const MAX_PLACES: Number = Number {
    key: "host.max_places",
    unit: "Places",
    min: 1,
    max: u64::MAX,
    default: Some(64),
    omitted: "",
    effect: "Limits how many Places can be live. Every start also needs the tenant and host reservations. The serving pack host defaults to a memory limit of 4 GiB plus 32 MiB per Place, capped by host memory when known, rounded down to whole GiB, with a 4 GiB minimum. On Linux, `RLIMIT_DATA` counts private writable mappings, including pages that have never been faulted in. `HIRSEL_MEMORY_LIMIT` overrides the computed limit.",
};
pub const IDLE: Number = Number {
    key: "host.idle_ms",
    default: Some(crate::host_v1::DEFAULT_IDLE_MS),
    effect: "Makes an idle Place eligible for passivation. Pending durable wake obligations still govern wakeup.",
    ..PLACE_TIMEOUT
};
pub const RETENTION: Number = Number {
    key: "host.recording.retention_days",
    unit: "days",
    min: 1,
    max: u64::MAX / 86_400,
    default: None,
    omitted: "Required when registering a recorded group.",
    effect: "Sets the requested tape pin lifetime. The host verifies that the absolute expiry fits before starting a recording.",
};

pub const ADMISSION_MS: Number = Number {
    key: "host.operator.admission_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_MS_MAX,
    default: Some(crate::host_v1::DEFAULT_ADMISSION_MS),
    omitted: "",
    effect: "Bounds a new admission from its first Begin. Reattachment keeps the recorded deadline.",
};
pub const CUTOVER_PAUSE_MS: Number = Number {
    key: "host.operator.cutover_pause_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_MS_MAX,
    default: Some(crate::host_v1::DEFAULT_CUTOVER_PAUSE_MS),
    omitted: "",
    effect: "Binds the pause in the durable deploy row. A retry uses the same pause.",
};
pub const EVOLVE_PAUSE_ROWS: Number = Number {
    key: "evolve.pause_rows",
    unit: "source rows",
    min: 0,
    max: u64::MAX,
    default: Some(crate::host_v1::DEFAULT_EVOLVE_PAUSE_ROWS),
    omitted: "",
    effect: "Maximum dirty source rows a prepared deployment may evaluate while writes are paused.",
};
pub const EVOLVE_ROUNDS: Number = Number {
    key: "evolve.rounds",
    unit: "rounds",
    min: 1,
    max: u64::MAX,
    default: Some(crate::host_v1::DEFAULT_EVOLVE_ROUNDS),
    omitted: "",
    effect: "Maximum catch-up attempts for a prepared row build, counting renewals and drift.",
};
pub const SOURCE_BYTES: Number = Number {
    key: "host.operator.source_bytes",
    unit: "bytes",
    min: 1,
    max: 16 << 20,
    default: Some(crate::host_v1::DEFAULT_SOURCE_BYTES),
    omitted: "",
    effect: "Bounds the total file content of a new source tree. Source and manifest must fit the launcher frame together.",
};
pub const MANIFEST_BYTES: Number = Number {
    key: "host.operator.manifest_bytes",
    unit: "bytes",
    min: 1,
    max: 16 << 20,
    default: Some(crate::host_v1::DEFAULT_MANIFEST_BYTES),
    omitted: "",
    effect: "Bounds the encoded source manifest before decoding. The complete request must also fit the catalog and transport.",
};
pub const DIAGNOSTICS_BYTES: Number = Number {
    key: "host.operator.diagnostics_bytes",
    unit: "bytes",
    min: 1,
    // AdmissionFailed carries a tag, attempt, failure tag and string length.
    max: (16 << 20) - 28,
    default: Some(crate::host_v1::DEFAULT_DIAGNOSTICS_BYTES),
    omitted: "",
    effect: "Bounds compiler diagnostics, including their omission marker, inside the launcher frame. Omitted output is marked.",
};
pub const REPLY_BYTES: Number = Number {
    key: "host.operator.reply_bytes",
    unit: "bytes",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_REPLY_BYTES),
    omitted: "",
    effect: "Bounds one complete logical reply. The host accounts for its wire headers and the client funds ordered reassembly.",
};
pub const WORKLOAD_PAGE: Number = Number {
    key: "host.operator.workload_page",
    unit: "groups",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_WORKLOAD_PAGE),
    omitted: "",
    effect: "Limits the catalog rows scanned per workload page. The cursor resumes after the last scanned group.",
};
pub const EVENT_RETENTION: Number = Number {
    key: "host.operator.event_retention",
    unit: "events",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_EVENT_RETENTION),
    omitted: "",
    effect: "Reserves the volatile lifecycle history at host open. A cursor older than the first retained event reports a gap.",
};
pub const EVENT_PAGE: Number = Number {
    key: "host.operator.event_page",
    unit: "events",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_EVENT_PAGE),
    omitted: "",
    effect: "Limits matching lifecycle events per page. The cursor advances through the scanned events.",
};
pub const BACKOFF_FIRST: Number = Number {
    key: "host.restart.backoff_first",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_BACKOFF_FIRST),
    omitted: "",
    effect: "Sets the first delayed retry after an immediate retry. It must fit host.restart.max.",
};
pub const MAX: Number = Number {
    key: "host.restart.max",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_MAX),
    omitted: "",
    effect: "Bounds the doubling delay between eligible retries. Deployment identity still gates every retry.",
};
pub const HEALTHY_RESET: Number = Number {
    key: "host.restart.healthy_reset",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_HEALTHY_RESET),
    omitted: "",
    effect: "A healthy run of this length resets the next retry to immediate.",
};
pub const INTERVAL: Number = Number {
    key: "host.gc.interval",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_INTERVAL),
    omitted: "",
    effect: "Schedules a collection after reconciliation. Roots and live reservations govern each deletion.",
};
pub const PUBLICATION_GRACE: Number = Number {
    key: "host.gc.publication_grace",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_PUBLICATION_GRACE),
    omitted: "",
    effect: "Protects recently published code objects during collection. Reachable or reserved objects remain protected at any age.",
};
pub const PLACE_KEY_BYTES: Number = Number {
    key: "host.places.key_bytes",
    unit: "bytes",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_KEY_BYTES),
    omitted: "",
    effect: "Bounds the application key of `places.ensure`. A longer key is refused `Full(KeyBytes(n))` before the catalog is read.",
};
pub const PLACE_SEED_BYTES: Number = Number {
    key: "host.places.seed_bytes",
    unit: "bytes",
    min: 1,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_SEED_BYTES),
    omitted: "",
    effect: "Bounds the seed of `places.ensure`. A longer seed is refused `Full(SeedBytes(n))` before the catalog is read.",
};
pub const PLACE_IMAGE_BYTES: Number = Number {
    key: "host.places.image_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_IMAGE_BYTES),
    omitted: "",
    effect: "Bounds the assembled executable and packed serving module of one open class template.",
};
pub const PLACE_WORKSPACE_BYTES: Number = Number {
    key: "host.places.workspace.bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_WORKSPACE_BYTES),
    omitted: "",
    effect: "The room each pack host keeps unspent for its packed Places' recovery, cut, checkpoint and reclaim phases. It widens a Place's root limit for one phase, never past the Place's `memory_bytes`, and takes the bytes back when the phase ends.",
};
pub const PLACE_WORKSPACE_RESERVE: Number = Number {
    key: "host.places.workspace.reserve",
    unit: "bytes",
    min: 0,
    max: isize::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_WORKSPACE_RESERVE),
    omitted: "",
    effect: "The part of `host.places.workspace.bytes` only the closes of Places the pack host is stopping may take. It must be less than `host.places.workspace.bytes`.",
};
pub const PLACE_WORKSPACE_HOLD: Number = Number {
    key: "host.places.workspace.hold_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_S_MAX * 1000,
    default: Some(crate::host_v1::DEFAULT_PLACE_WORKSPACE_HOLD_MS),
    omitted: "",
    effect: "How long a packed Place may hold workspace bytes. A Place holding them longer is stopped and returns by a claim.",
};
pub const PLACE_PACK_PROCESSES: Number = Number {
    key: "host.places.pack_processes",
    unit: "processes",
    min: 0,
    max: u32::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_PACK_PROCESSES),
    omitted: "",
    effect: "Caps the pack host processes one launcher runs across every serving pool, counting starting, serving and draining hosts until the operating system has reaped each. A start that needs another pack host when all are held is refused and retried; it never spills into another pool's host. Zero disables packed starts: an owner-pool Place then runs in its own process and a required pool is refused.",
};
pub const PLACE_PUBLISH_SLOTS: Number = Number {
    key: "host.places.publish.slots",
    unit: "admissions",
    min: 1,
    max: crate::host_v1::LAUNCHER_ADMISSION_SLOTS - 1,
    default: Some(crate::host_v1::DEFAULT_PLACE_PUBLISH_SLOTS),
    omitted: "",
    effect: "Caps concurrent open class publications and reserves at least one launcher admission slot for operator requests.",
};
pub const PLACE_PUBLISH_CPU: Number = Number {
    key: "host.places.publish.cpu_seconds",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(crate::host_v1::DEFAULT_PLACE_PUBLISH_CPU_SECONDS),
    omitted: "",
    effect: "Limits processor time (`RLIMIT_CPU`) per Source publish build child and law-gate child.",
};
pub const PLACE_PUBLISH_MEMORY: Number = Number {
    key: "host.places.publish.memory_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(crate::host_v1::DEFAULT_PLACE_PUBLISH_MEMORY_BYTES),
    omitted: "",
    effect: "Bounds the memory (`HIRSEL_MEMORY_LIMIT`) of each Source publish build child and law-gate child.",
};
pub const PLACE_PUBLISH_WALL: Number = Number {
    key: "host.places.publish.wall_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_MS_MAX,
    default: Some(crate::host_v1::DEFAULT_PLACE_PUBLISH_WALL_MS),
    omitted: "",
    effect: "Bounds the wall-clock time of each Source publish build child and law-gate child, inside `host.operator.admission_ms`. Expiry kills the child's whole process group.",
};
pub const FLEET_BACKGROUND: Number = Number {
    key: "host.fleet.background",
    unit: "items",
    min: 1,
    max: crate::host_v1::MAX_FLEET_BACKGROUND,
    default: Some(crate::host_v1::DEFAULT_FLEET_BACKGROUND),
    omitted: "",
    effect: "Sets the concurrent items of the Catalog's shared background scheduler.",
};
pub const REMOTE_DOWN_S: Number = Number {
    key: "host.remote.down_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(15),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Delays the next request after a failed request.",
};
pub const REMOTE_CONNECT_S: Number = Number {
    key: "host.remote.connect_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(5),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Bounds each HTTP connection attempt.",
};
pub const REMOTE_READ_S: Number = Number {
    key: "host.remote.read_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(30),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Bounds each HTTP read.",
};
pub const REMOTE_RECORD_BYTES: Number = Number {
    key: "host.remote.record_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: None,
    omitted: "Default: required.",
    effect: "The build host binds this when opening a remote cache. Bounds each record received from or written to a depot.",
};
pub const REMOTE_BLOB_BYTES: Number = Number {
    key: "host.remote.blob_bytes",
    unit: "bytes",
    min: 1,
    max: u64::MAX,
    default: None,
    omitted: "Default: required.",
    effect: "The build host binds this when opening a remote cache. Bounds each blob received from or written to a depot, and the entries of each pack written, so a whole std side.",
};
pub const REMOTE_WORK_BYTES: Number = Number {
    key: "host.remote.work_bytes",
    unit: "bytes",
    min: 1,
    max: u64::MAX,
    default: None,
    omitted: "Default: required.",
    effect: "The build host binds this when opening a remote cache. Bounds the entries one lookup receives (a record and its blobs, or a whole std side) and each catalog and pack index. Must cover host.remote.blob_bytes.",
};
pub const REMOTE_REQUESTS: Number = Number {
    key: "host.remote.requests",
    unit: "requests",
    min: 1,
    max: 256,
    default: Some(16),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Bounds the requests in flight to it at once, reads and uploads together.",
};
pub const REMOTE_DRAIN_S: Number = Number {
    key: "host.remote.drain_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(30),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Bounds how long a request that exits waits for its uploads; the uploads left are dropped. `hirsel serve` answers without waiting and uploads in the background.",
};

pub const DEV_RESCAN: Number = Number {
    key: "host.dev.rescan",
    default: Some(2000),
    effect: "Sets the interval between workspace rediscovery passes.",
    ..PLACE_TIMEOUT
};
pub const DEV_POLL: Number = Number {
    key: "host.dev.poll",
    default: Some(20),
    effect: "Sets the interval between child status polls.",
    ..PLACE_TIMEOUT
};
pub const DEV_STOP_GRACE: Number = Number {
    key: "host.dev.stop_grace",
    default: Some(5000),
    effect: "Allows a signaled child this long to exit before forced termination and reap.",
    ..PLACE_TIMEOUT
};
pub const DEV_READY: Number = Number {
    key: "host.dev.ready",
    default: Some(10000),
    effect: "Bounds the wait for a Place open reply. Only the expected reply proves readiness.",
    ..PLACE_TIMEOUT
};
pub const DEV_DESK_TIMELINE_BYTES: Number = Number {
    key: "host.dev.desk.timeline_bytes",
    unit: "bytes",
    min: 0,
    max: 1 << 30,
    default: Some(16 << 20),
    omitted: "",
    effect: "Bounds the bytes retained by a hirsel dev Place's in-memory session timeline across commits. Oldest entries evict first so retained bytes never exceed the bound. Zero disables the dev timeline; production hosts always retain zero timeline.",
};
pub const RESIDENT_IDLE: Number = Number {
    key: "host.compiler.resident.idle_exit",
    default: Some(600),
    effect: "Exits after this idle interval once all launched clients have disconnected.",
    ..BACKOFF_FIRST
};
pub const RESIDENT_COLLECT: Number = Number {
    key: "host.compiler.resident.collect_after",
    default: Some(1),
    effect: "Returns free allocator pages after this idle interval.",
    ..BACKOFF_FIRST
};
pub const RESIDENT_BUDGET: Number = Number {
    key: "host.compiler.resident.budget",
    min: 0,
    max: u64::MAX,
    default: None,
    omitted: "Defaults to a quarter of the inherited memory limit.",
    effect: "Sets the resident byte threshold between requests. Eviction spares the current working set. An explicit threshold must fit the inherited limit.",
    ..SOURCE_BYTES
};
pub const RESIDENT_PRESSURE: Number = Number {
    key: "host.compiler.resident.pressure",
    omitted: "Defaults to half the inherited memory limit.",
    effect: "Sets the resident byte threshold during a request. Only other working sets can be evicted. An explicit threshold must fit the inherited limit.",
    ..RESIDENT_BUDGET
};
pub const RESIDENT_LINKS: Number = Number {
    key: "host.compiler.resident.remembered_links",
    omitted: "Defaults to 268435456 bytes or the inherited memory limit, whichever is smaller.",
    effect: "Bounds the total executable and object bytes retained for incremental linking between requests. An explicit allowance must fit the inherited limit.",
    ..RESIDENT_BUDGET
};
pub const MIN_AGE: Number = Number {
    key: "host.registry.min_age_s",
    unit: "seconds",
    min: 0,
    max: u64::MAX,
    default: Some(259200),
    omitted: "",
    effect: "Minimum verified age for automatic selection. An exact version still needs valid inclusion and status proofs.",
};
pub const WITNESS_FRESH: Number = Number {
    key: "host.registry.witness_fresh_s",
    default: Some(crate::registry::DEFAULT_WITNESS_FRESH_S),
    effect: "Maximum age of either current witness signature. Future timestamps refuse.",
    ..MIN_AGE
};
pub const FETCH_WORKERS: Number = Number {
    key: "host.registry.fetch_workers",
    unit: "workers",
    min: 1,
    max: usize::MAX as u64,
    default: Some(8),
    omitted: "",
    effect: "Bounds concurrent registry fetches. The host checks that it can fund their frame buffers.",
};
pub const WORKER_SILENCE: Number = Number {
    key: "host.registry.worker_silence",
    default: Some(60),
    effect: "Bounds the wait for the next byte of a registry response.",
    ..BACKOFF_FIRST
};
pub const MODULE_CPU: Number = Number {
    key: "host.compiler.cpu_seconds",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(10),
    omitted: "",
    effect: "Limits processor time per local module worker.",
};
pub const MODULE_MEMORY: Number = Number {
    key: "host.compiler.memory_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(536870912),
    omitted: "",
    effect: "Bounds the memory of each local module worker.",
};
pub const MODULE_WALL: Number = Number {
    key: "host.compiler.wall_ms",
    unit: "milliseconds",
    min: 1,
    max: TIME_MS_MAX,
    default: Some(20000),
    omitted: "",
    effect: "The supervisor terminates the process group at the deadline.",
};
pub const MODULE_INPUT: Number = Number {
    key: "host.compiler.input_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(16777216),
    omitted: "",
    effect: "Bounds the complete module source and export selection before opening scratch.",
};
pub const MODULE_OUTPUT: Number = Number {
    key: "host.compiler.output_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(67108864),
    omitted: "",
    effect: "The supervisor refuses a module larger than this size.",
};
pub const MODULE_DIAGNOSTICS: Number = Number {
    key: "host.compiler.diagnostics_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(65536),
    omitted: "",
    effect: "Bounds retained worker diagnostics.",
};
pub const MODULE_EVALUATE_STEPS: Number = Number {
    key: "host.compiler.evaluate_steps",
    unit: "steps",
    min: 1,
    max: u64::MAX - 1,
    default: Some(50000000),
    omitted: "",
    effect: "Bounds the step limit one guest evaluation may ask for.",
};
pub const MODULE_EVALUATE_BYTES: Number = Number {
    key: "host.compiler.evaluate_bytes",
    unit: "bytes",
    min: 1,
    max: isize::MAX as u64,
    default: Some(16777216),
    omitted: "",
    effect: "Bounds the byte limit one guest evaluation may ask for. It may not exceed the worker memory.",
};
pub const MODULE_RETIRED: Number = Number {
    key: "host.compiler.retired_code_bytes",
    unit: "bytes",
    min: 0,
    max: u64::MAX,
    default: Some(256 << 20),
    omitted: "",
    effect: "Activation refuses before retiring more code than this budget. Live references keep their image callable.",
};
pub const SCHEMA_NODES: Number = Number {
    key: "host.data.schema_nodes",
    unit: "declaration work nodes",
    min: 1,
    max: hirsel_data::SchemaLimits::MAX_NODES,
    default: Some(hirsel_data::SchemaLimits::MAX_NODES),
    omitted: "",
    effect: "The compiler charges declaration visits and copied generic arguments before constructing a data witness. Published witnesses keep their original representation.",
};
pub const SCHEMA_DEPTH: Number = Number {
    key: "host.data.schema_depth",
    unit: "declaration traversal levels",
    min: 1,
    max: hirsel_data::SchemaLimits::MAX_DEPTH,
    default: Some(hirsel_data::SchemaLimits::MAX_DEPTH),
    omitted: "",
    effect: "The source lowerer refuses a traversal beyond this depth before constructing the witness.",
};
const ADDRESSABLE_MAX: u64 = usize::MAX as u64;
pub const ADMISSION_RECIPE: Number = Number {
    key: "admission.recipe_bytes",
    unit: "bytes",
    min: 1,
    max: ADDRESSABLE_MAX,
    default: Some(16 << 20),
    omitted: "",
    effect: "Bounds the encoded release recipe of one admission.",
};
pub const ADMISSION_CLOSURE: Number = Number {
    default: Some(196_608),
    key: "admission.closure_objects",
    unit: "objects",
    effect: "Bounds the members of one release closure besides its root and fixes the outstanding object-count reservation.",
    ..ADMISSION_RECIPE
};
pub const ADMISSION_OBJECT: Number = Number {
    default: Some(2 << 30),
    key: "admission.object_bytes",
    max: u64::MAX,
    effect: "Bounds the bytes of one uploaded closure bundle.",
    ..ADMISSION_RECIPE
};
pub const ADMISSION_DECODED: Number = Number {
    default: Some(2 << 30),
    key: "admission.decoded_bytes",
    effect: "Bounds the bytes the admission decoder allocates for one release.",
    ..ADMISSION_RECIPE
};
pub const ADMISSION_MEMBERS: Number = Number {
    default: Some(65_536),
    key: "admission.members",
    unit: "groups",
    effect: "Bounds the groups of one release recipe.",
    ..ADMISSION_RECIPE
};
pub const ADMISSION_EDGES: Number = Number {
    default: Some(4 << 20),
    key: "admission.edges",
    unit: "references",
    effect: "Bounds the decoded reference slots of one release.",
    ..ADMISSION_RECIPE
};
pub const NUMERIC: &[Number] = &[
    ADMISSION_RECIPE,
    ADMISSION_CLOSURE,
    ADMISSION_OBJECT,
    ADMISSION_DECODED,
    ADMISSION_MEMBERS,
    ADMISSION_EDGES,
    SCHEMA_NODES,
    SCHEMA_DEPTH,
    BUILD_ROOT,
    NATIVE_INSTANCE_LIMIT,
    STACK_RESERVE,
    BUILD_WORKERS,
    TEST_ROOT,
    TEST_RUN_ROOT,
    PLACE_BYTES,
    PLACE_TIMEOUT,
    CALL_TIMEOUT,
    MAX_PLACES,
    IDLE,
    ADMISSION_MS,
    CUTOVER_PAUSE_MS,
    EVOLVE_PAUSE_ROWS,
    EVOLVE_ROUNDS,
    SOURCE_BYTES,
    MANIFEST_BYTES,
    DIAGNOSTICS_BYTES,
    REPLY_BYTES,
    WORKLOAD_PAGE,
    EVENT_RETENTION,
    EVENT_PAGE,
    BACKOFF_FIRST,
    MAX,
    HEALTHY_RESET,
    INTERVAL,
    PUBLICATION_GRACE,
    PLACE_KEY_BYTES,
    PLACE_SEED_BYTES,
    PLACE_IMAGE_BYTES,
    PLACE_WORKSPACE_BYTES,
    PLACE_WORKSPACE_RESERVE,
    PLACE_WORKSPACE_HOLD,
    PLACE_PACK_PROCESSES,
    PLACE_PUBLISH_SLOTS,
    PLACE_PUBLISH_CPU,
    PLACE_PUBLISH_MEMORY,
    PLACE_PUBLISH_WALL,
    FLEET_BACKGROUND,
    RETENTION,
    REMOTE_DOWN_S,
    REMOTE_CONNECT_S,
    REMOTE_READ_S,
    REMOTE_RECORD_BYTES,
    REMOTE_BLOB_BYTES,
    REMOTE_WORK_BYTES,
    REMOTE_REQUESTS,
    REMOTE_DRAIN_S,
    DEV_RESCAN,
    DEV_POLL,
    DEV_STOP_GRACE,
    DEV_READY,
    DEV_DESK_TIMELINE_BYTES,
    MODULE_CPU,
    MODULE_MEMORY,
    MODULE_WALL,
    MODULE_INPUT,
    MODULE_OUTPUT,
    MODULE_DIAGNOSTICS,
    MODULE_EVALUATE_STEPS,
    MODULE_EVALUATE_BYTES,
    MODULE_RETIRED,
    RESIDENT_IDLE,
    RESIDENT_COLLECT,
    RESIDENT_BUDGET,
    RESIDENT_PRESSURE,
    RESIDENT_LINKS,
    MIN_AGE,
    WITNESS_FRESH,
    FETCH_WORKERS,
    WORKER_SILENCE,
];
pub const RECORDING: &str = "build.recording";
pub const OPERATOR_LISTEN: &str = "host.operator_listen";
pub const FLEET_LISTEN: &str = "host.fleet.listen";
pub const BUCKET_CRED: &str = "host.bucket.cred";
pub const JOURNAL: &str = "host.journal";
pub const JOURNAL_OP_MS: &str = "host.journal.op_ms";
pub const JOURNAL_LANES: &str = "host.journal.lanes";
pub const JOURNAL_JANITOR_SHARE: &str = "host.journal.janitor_share";

pub enum RootLimit {
    Development,
    Release,
    AdHocTest,
}

pub fn root_limit(value: Option<u64>, scope: RootLimit) -> Result<u64, String> {
    match (value, scope) {
        (Some(value), RootLimit::AdHocTest) => TEST_ROOT.check(value),
        (Some(value), _) => BUILD_ROOT.check(value),
        (None, RootLimit::Development) => Ok(DEVELOPMENT_ROOT),
        (None, RootLimit::Release) => Err(format!(
            "{key} is required for release builds\n  \
             pass --set {key}={DEVELOPMENT_ROOT} or write build: Some(Build(root_limit: Some({DEVELOPMENT_ROOT}))) in hirsel.hcfg\n  \
             (a development build defaults to {DEVELOPMENT_ROOT} bytes)",
            key = BUILD_ROOT.key
        )),
        (None, RootLimit::AdHocTest) => {
            Err(format!("{} is required for ad hoc tests", TEST_ROOT.key))
        }
    }
}

/// The bytes of one launcher frame: the operator source tree and its manifest share it.
pub const LAUNCHER_FRAME: u64 = 16 << 20;

/// What the sum of a bound's settings may not exceed.
#[derive(Clone, Copy)]
pub enum Limit {
    /// Another setting's value.
    Key(Number),
    /// A fixed byte count, by name.
    Fixed(&'static str, u64),
}

/// The sum of `parts` may not exceed `limit`.
pub struct Bound {
    pub parts: &'static [Number],
    pub limit: Limit,
}

/// Every bound one setting places on another. A caller binding settings passes
/// the values it resolved to `check_bounds`, which checks each bound whose keys
/// it was given.
pub const BOUNDS: &[Bound] = &[
    Bound {
        parts: &[PLACE_BYTES],
        limit: Limit::Key(BUILD_ROOT),
    },
    Bound {
        parts: &[BACKOFF_FIRST],
        limit: Limit::Key(MAX),
    },
    Bound {
        parts: &[SOURCE_BYTES, MANIFEST_BYTES],
        limit: Limit::Fixed("the launcher frame", LAUNCHER_FRAME),
    },
    Bound {
        parts: &[REMOTE_BLOB_BYTES],
        limit: Limit::Key(REMOTE_WORK_BYTES),
    },
    Bound {
        parts: &[MODULE_EVALUATE_BYTES],
        limit: Limit::Key(MODULE_MEMORY),
    },
];

/// Checks every bound in `BOUNDS` whose settings all appear in `values`.
pub fn check_bounds(values: &[(Number, u64)]) -> Result<(), String> {
    let value = |key: &str| values.iter().find(|(n, _)| n.key == key).map(|&(_, v)| v);
    for bound in BOUNDS {
        let (limit_name, limit) = match bound.limit {
            Limit::Key(number) => (number.key, value(number.key)),
            Limit::Fixed(name, bytes) => (name, Some(bytes)),
        };
        let parts: Option<Vec<u64>> = bound.parts.iter().map(|n| value(n.key)).collect();
        let (Some(limit), Some(parts)) = (limit, parts) else {
            continue;
        };
        let sum = parts.iter().try_fold(0u64, |sum, &v| sum.checked_add(v));
        if sum.is_none_or(|sum| sum > limit) {
            let names: Vec<_> = bound.parts.iter().map(|n| n.key).collect();
            return Err(format!(
                "{} ({}) exceeds {limit_name} ({limit})",
                names.join(" plus "),
                parts
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(" + "),
            ));
        }
    }
    Ok(())
}

pub fn reference() -> String {
    use std::fmt::Write as _;
    let mut out = String::from(
        "# Launch settings\n\n<!-- Generated by hirsel settings describe launch. -->\n",
    );
    for setting in NUMERIC {
        let anchor = setting.key.replace(['.', '_'], "-");
        write!(
            out,
            "\n<a id=\"{anchor}\"></a>\n\n## `{}`\n\nAccepts a `u64` in {} from {} through {}.",
            setting.key, setting.unit, setting.min, setting.max,
        )
        .unwrap();
        if let Some(value) = setting.default {
            match setting.key {
                "build.root_limit" => write!(out, " Development Place builds and the local dev Place profile default to {DEV_PLACE_ROOT} bytes. Other development builds default to {value} bytes."),
                "tests.root_limit" => write!(out, " A manifest test suite defaults to {value} bytes."),
                _ => write!(out, " Defaults to {value} {}.", setting.unit),
            }.unwrap();
        }
        if !setting.omitted.is_empty() {
            write!(out, " {}", setting.omitted).unwrap();
        }
        writeln!(out, "\n\n{}", setting.effect).unwrap();
    }
    writeln!(out, "\n<a id=\"build-recording\"></a>\n\n## `{RECORDING}`\n\nAccepts a boolean and defaults to false. Binds when building an executable from source or from a recipe. True requires a recording runtime and does not activate a tape. Emitting a recipe or static library refuses true.").unwrap();
    writeln!(out, "\n<a id=\"host-control-listen\"></a>\n\n## `host.control_listen`\n\nThe UDP address of the local Fleet controller. Defaults to `127.0.0.1:7443`.").unwrap();
    writeln!(out, "\n<a id=\"host-operator-listen\"></a>\n\n## `{OPERATOR_LISTEN}`\n\nAccepts an `IP:PORT` at launcher startup and has no default. With an operator socket, the launcher binds QUIC on UDP and pairing on TCP at this address.").unwrap();
    writeln!(out, "\n<a id=\"host-fleet-listen\"></a>\n\n## `{FLEET_LISTEN}`\n\nAccepts an `IP:PORT` at launcher startup and has no default. Binds only with an operator socket. On an enrolled host the launcher runs the Fleet link helper `fleet_link` on this UDP address; without it the host runs no link endpoint.").unwrap();
    writeln!(out, "\n<a id=\"host-bucket-credentials\"></a>\n\n## `host.bucket` credentials\n\n`{BUCKET_CRED}` names a host-sealed Fleet seat credential as `sealed:NAME`. It has no default. Host startup opens the envelope, and each seat launch reads its current generation. The catalog refuses a bucket-backed order with `NoCredentials` before recording its generation.").unwrap();
    writeln!(out, "\n<a id=\"host-journal\"></a>\n\n## `host.journal` settings\n\n`{JOURNAL}` holds a `store.StreamPlan` document for a streamed Fleet host, paired with `{JOURNAL_OP_MS}` (positive milliseconds), `{JOURNAL_LANES}` (`COUNT,BYTES`, both positive: the helper's own client; the plan's `pool.lanes` sizes the lane pool that serves seats' object links), and `{JOURNAL_JANITOR_SHARE}` (positive Store opening bytes). None has a default; setting any requires all four, an operator socket, and `{BUCKET_CRED}`.").unwrap();
    out
}
