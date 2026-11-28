//! Launch settings bind before building an artifact or starting a child.

pub struct Number {
    pub key: &'static str,
    unit: &'static str,
    min: u64,
    max: u64,
    default: Option<u64>,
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
pub const HOST_IDLE_MS: u64 = 30_000;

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
    default: Some(HOST_IDLE_MS),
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

pub const NUMERIC: &[Number] = &[
    BUILD_ROOT,
    TEST_ROOT,
    TEST_RUN_ROOT,
    PLACE_BYTES,
    PLACE_TIMEOUT,
    CALL_TIMEOUT,
    MAX_PLACES,
    IDLE,
    RETENTION,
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
    writeln!(out, "\n<a id=\"host-lifecycle\"></a>\n\n## `{LIFECYCLE}`\n\nAccepts `managed` or `leader` at launcher startup. Linux requires a choice. Other platforms default to leader and refuse managed. Managed requires delegated cgroup v2.").unwrap();
    out
}
