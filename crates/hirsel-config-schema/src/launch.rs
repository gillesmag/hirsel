//! Launch settings bind before building an artifact or starting a child.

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
    effect: "Sets the executable's root allowance. The limit contributes to its identity.",
};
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
    default: None,
    omitted: "Required for platform host startup.",
    effect: "Limits how many Places can be live. Every start also needs the tenant and host reservations.",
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
    omitted: "Required when registering a recording destination.",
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
pub const REMOTE_DOWN_S: Number = Number {
    key: "host.remote.down_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(15),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Delays the next request after a failed request.",
};
pub const REMOTE_MISSING_S: Number = Number {
    key: "host.remote.missing_s",
    unit: "seconds",
    min: 1,
    max: TIME_S_MAX,
    default: Some(30),
    omitted: "",
    effect: "The build host binds this when opening a remote cache. Delays another lookup of a missing name.",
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
    effect: "The build host binds this when opening a remote cache. Bounds one signed record including its signature, on download and upload.",
};
pub const REMOTE_BLOB_BYTES: Number = Number {
    key: "host.remote.blob_bytes",
    unit: "bytes",
    min: 1,
    max: u64::MAX,
    default: None,
    omitted: "Default: required.",
    effect: "The build host binds this when opening a remote cache. Bounds each transferred blob, including a packed std side.",
};
pub const REMOTE_WORK_BYTES: Number = Number {
    key: "host.remote.work_bytes",
    unit: "bytes",
    min: 1,
    max: u64::MAX,
    default: None,
    omitted: "Default: required.",
    effect: "The build host binds this when opening a remote cache. Bounds all blob bytes named by one record. Must cover host.remote.blob_bytes.",
};

pub const NUMERIC: &[Number] = &[
    BUILD_ROOT,
    TEST_ROOT,
    TEST_RUN_ROOT,
    PLACE_BYTES,
    PLACE_TIMEOUT,
    CALL_TIMEOUT,
    MAX_PLACES,
    IDLE,
    ADMISSION_MS,
    CUTOVER_PAUSE_MS,
    SOURCE_BYTES,
    MANIFEST_BYTES,
    DIAGNOSTICS_BYTES,
    REPLY_BYTES,
    BACKOFF_FIRST,
    MAX,
    HEALTHY_RESET,
    INTERVAL,
    PUBLICATION_GRACE,
    RETENTION,
    REMOTE_DOWN_S,
    REMOTE_MISSING_S,
    REMOTE_CONNECT_S,
    REMOTE_READ_S,
    REMOTE_RECORD_BYTES,
    REMOTE_BLOB_BYTES,
    REMOTE_WORK_BYTES,
];
pub const RECORDING: &str = "build.recording";
pub const LIFECYCLE: &str = "host.lifecycle";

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
        (None, RootLimit::Release) => {
            Err(format!("{} is required for release builds", BUILD_ROOT.key))
        }
        (None, RootLimit::AdHocTest) => {
            Err(format!("{} is required for ad hoc tests", TEST_ROOT.key))
        }
    }
}

pub fn check_place_budget(bytes: u64, root: u64) -> Result<(), String> {
    if bytes > root {
        return Err(format!(
            "{}: {bytes} bytes exceeds the root allowance of {root} bytes",
            PLACE_BYTES.key
        ));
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
                "build.root_limit" => write!(out, " Development builds default to {value} bytes. The local dev profile uses {DEV_PLACE_ROOT} bytes when it supplies the grants."),
                "tests.root_limit" => write!(out, " A manifest test suite defaults to {value} bytes."),
                _ => write!(out, " Defaults to {value} {}.", setting.unit),
            }.unwrap();
        }
        if !setting.omitted.is_empty() {
            write!(out, " {}", setting.omitted).unwrap();
        }
        writeln!(out, "\n\n{}", setting.effect).unwrap();
    }
    writeln!(out, "\n<a id=\"build-recording\"></a>\n\n## `{RECORDING}`\n\nAccepts a boolean and defaults to false. Binds when building an artifact. True requires a recording runtime and does not activate a tape.").unwrap();
    writeln!(out, "\n<a id=\"host-lifecycle\"></a>\n\n## `{LIFECYCLE}`\n\nAccepts `managed` or `leader` at launcher startup. An explicit choice is required. Platforms without cgroups require leader. Managed requires delegated cgroup v2.").unwrap();
    out
}
