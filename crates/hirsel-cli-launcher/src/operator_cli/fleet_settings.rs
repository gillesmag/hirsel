//! Fleet controller settings read by the launcher.
use std::env;

type Error = Box<dyn std::error::Error>;

/// The `fleet.bucket.*` settings the launcher reads at external Fleet founding. docs/operator-settings.md is generated from these lines.
pub(crate) const CONTROLLER_SETTINGS: [(&str, &str, &str); 4] = [
    (
        "fleet.bucket.endpoint",
        "HIRSEL_FLEET_BUCKET_ENDPOINT",
        "No default. The S3 endpoint URL of the bucket the Fleet's Places live in. Set it when founding an external Fleet. A single-box host without external bucket settings opens local_bucket.",
    ),
    (
        "fleet.bucket.aws_region",
        "HIRSEL_FLEET_BUCKET_REGION",
        "No default. The bucket's signing region. With an endpoint set, omission refuses the start with `Missing(\"fleet.bucket.aws_region\")`.",
    ),
    (
        "fleet.bucket.name",
        "HIRSEL_FLEET_BUCKET_NAME",
        "No default. The bucket's name, addressed path-style. With an endpoint set, omission refuses the start with `Missing(\"fleet.bucket.name\")`.",
    ),
    (
        "fleet.bucket.prefix",
        "HIRSEL_FLEET_BUCKET_PREFIX",
        "Defaults to the empty prefix. The Fleet's key prefix in the bucket. Place P's Store is the prefix `<prefix>place/<P>/`, which the controller reads the Place's head from.",
    ),
];

/// `fleet.bucket.recover_days` (G-82, G-84): the setting, the launcher's name for it and
/// what it holds. docs/operator-settings.md is generated from these lines.
pub(crate) const RECOVER_DAYS: (&str, &str, &str) = (
    "fleet.bucket.recover_days",
    "HIRSEL_FLEET_BUCKET_RECOVER_DAYS",
    "Defaults to 7 days. Accepts 1 through 3650; 0 and anything outside the range refuse the start, and no value waives the check. The days the Fleet bucket keeps an overwritten or deleted object as a noncurrent version, so the bucket owner can restore a Place's prefix after the seat credential is abused. At each start, before it elects or writes anything, and every hour after, a controller on a Fleet Bucket reads the bucket's versioning and lifecycle rules over the Fleet prefix. It requires versioning `Enabled`; an enabled rule whose filter is a prefix of the Fleet prefix, with no tag or size filter, that expires noncurrent versions after at least this many days with no newer-noncurrent-versions count and removes expired delete markers; no rule reaching the prefix that expires noncurrent versions sooner; no rule reaching it that expires current objects; and no rule reaching `PREFIX/code/`, where bucket hosts keep every release's closure, that transitions objects. A start that fails refuses with the failing rule's text and writes nothing under the prefix. A later check that fails sets the Fleet Unprotected: `hirsel fleet status` shows the text first and operator Placements are refused with it until a check passes, while existing Places keep serving; a check that cannot read the bucket changes nothing and is logged. The seat credential (`host.bucket.cred`) needs get, put, plain delete and list under `PREFIX/place/`, get and put (with no delete) under `PREFIX/code/`, and must be denied `s3:DeleteObjectVersion`, `s3:PutBucketVersioning` and `s3:PutLifecycleConfiguration`: a bucket host whose seat credential may delete a version does not start. The controller's control-prefix credential (`fleet_control_write`) also needs `s3:GetBucketVersioning` and `s3:GetLifecycleConfiguration`. Fleet sends only plain deletes and never changes the bucket's configuration, so an erased Place is unreadable through Fleet at once while its bytes stay recoverable, and billed, for the lifecycle rule's days plus the provider's lifecycle lag. To erase sooner, lower the rule's days and this setting together, which shortens the recovery window by the same amount.",
);

const RECOVER_DAYS_DEFAULT: u32 = 7;

const RECOVER_DAYS_MAX: u32 = 3650;

/// `fleet.bucket.recover_days` from the launcher's environment: the default when unset,
/// else 1 through 3650 days. Zero refuses: there is no waiver (G-84).
pub(crate) fn recover_days() -> Result<u32, Error> {
    let (key, name, _) = RECOVER_DAYS;
    let Some(text) = env::var(name).ok().filter(|v| !v.is_empty()) else {
        return Ok(RECOVER_DAYS_DEFAULT);
    };
    text.parse::<u32>()
        .ok()
        .filter(|days| (1..=RECOVER_DAYS_MAX).contains(days))
        .ok_or_else(|| format!("{key} accepts 1 through {RECOVER_DAYS_MAX} days").into())
}

/// `fleet.place.host_max` and `fleet.place.batch`: the controller's caps on host-requested
/// Places, beside the other settings the launcher passes the controller as arguments.
/// docs/operator-settings.md is generated from these lines.
pub(crate) const PLACE_HOST_MAX: (&str, &str, &str) = (
    "fleet.place.host_max",
    "HIRSEL_FLEET_PLACE_HOST_MAX",
    "Defaults to 64. Accepts 1 through 1048576; 0 and anything outside the range refuse the start. The Places one node may hold that its own class children asked for and whose removal is not yet pinned. A want past it is refused `Full` and the child's wake retries by backoff; a Place frees its slot only when its terminal head is installed and pinned, when it moves to `fleet.place.host_retained_max`, so a host that refuses its own Orders gains no slot until then. Each Place costs the controller memory and bucket head reads until the controller's per-Place cost falls, so raise it only with that budget in hand. Operator Placements do not count against it.",
);

pub(crate) const SCORE_PREFER_PPM: (&str, &str, &str) = (
    "fleet.place.score_prefer_ppm",
    "HIRSEL_FLEET_PLACE_SCORE_PREFER_PPM",
    "Defaults to 1000000. Below this load score, prefer a node already holding the requested pool. Set to 0 to rank by load alone. Must be at most fleet.place.score_max_ppm.",
);

pub(crate) const SCORE_MAX_PPM: (&str, &str, &str) = (
    "fleet.place.score_max_ppm",
    "HIRSEL_FLEET_PLACE_SCORE_MAX_PPM",
    "Defaults to 2000000. A node at or above this load score in parts per million is ineligible for automatic placement. Accepts 1 through 4294967295.",
);

pub(crate) fn score_thresholds() -> Result<(u32, u32), Error> {
    let max = bounded_count(SCORE_MAX_PPM, 2_000_000, 1, u32::MAX)?;
    let prefer = bounded_count(SCORE_PREFER_PPM, 1_000_000, 0, u32::MAX)?;
    if prefer > max {
        return Err("fleet.place.score_prefer_ppm exceeds fleet.place.score_max_ppm".into());
    }
    Ok((prefer, max))
}

/// See [`PLACE_HOST_MAX`].
pub(crate) const PLACE_HOST_RETAINED_MAX: (&str, &str, &str) = (
    "fleet.place.host_retained_max",
    "HIRSEL_FLEET_PLACE_HOST_RETAINED_MAX",
    "Defaults to 64. Accepts 1 through 1048576; 0 and anything outside the range refuse the start. The removed Places one node's class children asked for that are retained: their terminal head is pinned and their retention window has not yet been erased. A want past it is refused `Full`, so a host that creates and removes Places inside a window is bounded here rather than by `fleet.place.host_max`. A retained Place costs the controller no memory and no bucket reads until its window ends; raise it when a class churns Places inside its window.",
);

/// See [`PLACE_HOST_MAX`].
pub(crate) const PLACE_BATCH: (&str, &str, &str) = (
    "fleet.place.batch",
    "HIRSEL_FLEET_PLACE_BATCH",
    "Defaults to 64. Accepts 1 through 1024; 0 and anything outside the range refuse the start. The host-requested Place wants the controller takes in one turn, at most one per host in rotation, before it waits once for the turn to be durable and answers them. It also bounds the wants the controller keeps waiting per host and the wants a host's link helper keeps in flight. A larger batch issues more Places per durable wait; a smaller one answers each want sooner.",
);

/// `fleet.control.head_clients`, `fleet.control.background` and `fleet.control.cold_heads_per_s`:
/// the controller's head-reader pool and cold-Place sweep settings (docs/spec/fleet.md FLT-2
/// "Cold and hot Places"). docs/operator-settings.md is generated from these lines.
pub(crate) const CONTROL_HEAD_CLIENTS: (&str, &str, &str) = (
    "fleet.control.head_clients",
    "HIRSEL_FLEET_CONTROL_HEAD_CLIENTS",
    "Defaults to 64. Accepts 1 through 4096; 0 and anything outside the range refuse the start. The pooled reader clients the controller keeps for Place head reads, plus one more client for inline reads a handler makes itself. Clients start on first need and are retargeted per read.",
);

/// See [`CONTROL_HEAD_CLIENTS`].
pub(crate) const CONTROL_BACKGROUND: (&str, &str, &str) = (
    "fleet.control.background",
    "HIRSEL_FLEET_CONTROL_BACKGROUND",
    "Defaults to 1. Accepts 1 through 64; 0 and anything outside the range refuse the start. The concurrent background items the controller's shared scheduler runs at once (cold-Place head sweep and paged drain pass).",
);

/// See [`CONTROL_HEAD_CLIENTS`].
pub(crate) const CONTROL_COLD_HEADS_PER_S: (&str, &str, &str) = (
    "fleet.control.cold_heads_per_s",
    "HIRSEL_FLEET_CONTROL_COLD_HEADS_PER_S",
    "Defaults to 10. Accepts 0 through 1000; anything outside the range refuses the start. Cold-Place head checks per second across the Fleet, read in Place order by the shared scheduler. Setting 0 turns the cold-head sweep off: cold Places are then refreshed only when an event reads their head.",
);

/// `fleet.horizon.time_reserve_ms`: durable Fleet-time reservation window (docs/spec/fleet.md
/// "Fleet time"). docs/operator-settings.md is generated from these lines.
pub(crate) const HORIZON_TIME_RESERVE_MS: (&str, &str, &str) = (
    "fleet.horizon.time_reserve_ms",
    "HIRSEL_FLEET_HORIZON_TIME_RESERVE_MS",
    "Defaults to 10000. Accepts 1 through 600000; 0 and anything outside the range refuse the start. The milliseconds ahead of its synchronized clock that a Fleet controller reserves durably in `fleet.horizon_clock` before signing `HorizonTime` proofs without a durable write per proof. A successor at takeover answers `TimeUnavailable` until its clock reaches the predecessor's reservation.",
);

/// `fleet.score.window_s` (SPEC 9424 §11.7): how long a cleanly parked Place's planned
/// bytes stay in `Node.wanted_bytes`. docs/operator-settings.md is generated from these lines.
pub(crate) const SCORE_WINDOW_S: (&str, &str, &str) = (
    "fleet.score.window_s",
    "HIRSEL_FLEET_SCORE_WINDOW_S",
    "Defaults to 3600 seconds. Accepts 60 through 86400; 0 and anything outside the range refuse the start. How long a cleanly parked Place's planned bytes keep counting in the node view's wanted_bytes after it stops, so a host whose Places go idle does not look empty to move scoring.",
);

pub(crate) const MOVE_MAX_OUTBOX: (&str, &str, &str) = (
    "place.move.max_outbox",
    "HIRSEL_PLACE_MOVE_MAX_OUTBOX",
    "Defaults to 8 outstanding commands. At least two slots fund a primary claim and its recovery. The complete controller row must fit the Store value limit. An existing row with more outstanding commands refuses a smaller limit.",
);

pub(crate) const MOVE_MAX_HISTORY: (&str, &str, &str) = (
    "place.move.max_history",
    "HIRSEL_PLACE_MOVE_MAX_HISTORY",
    "Defaults to 16 settled attempt IDs. Zero retains no settled IDs. The complete controller row must fit the Store value limit.",
);

pub(crate) fn move_limits() -> Result<[Option<u32>; 2], Error> {
    fn read((key, name, _): (&str, &str, &str), min: u32) -> Result<Option<u32>, Error> {
        match env::var(name) {
            Ok(text) => parse_move_limit(key, &text, min).map(Some),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => {
                Err(format!("{key} expects an unsigned count").into())
            }
        }
    }
    Ok([read(MOVE_MAX_OUTBOX, 2)?, read(MOVE_MAX_HISTORY, 0)?])
}

pub(crate) fn parse_move_limit(key: &str, text: &str, min: u32) -> Result<u32, Error> {
    text.parse::<u32>()
        .ok()
        .filter(|&count| count >= min)
        .ok_or_else(|| format!("{key} accepts {min} through {}", u32::MAX).into())
}

/// Parse one bounded unsigned count: `default` when unset/empty, else `min` through `max`.
fn parse_bounded_count(
    key: &str,
    text: Option<&str>,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, Error> {
    let Some(text) = text.filter(|v| !v.is_empty()) else {
        return Ok(default);
    };
    text.parse::<u32>()
        .ok()
        .filter(|count| (min..=max).contains(count))
        .ok_or_else(|| format!("{key} accepts {min} through {max}").into())
}

/// A bounded count from the launcher's environment: `default` when unset, else `min`
/// through `max`.
pub(crate) fn bounded_count(
    (key, name, _): (&str, &str, &str),
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, Error> {
    let text = env::var(name).ok();
    parse_bounded_count(key, text.as_deref(), default, min, max)
}

/// `fleet.place.host_max` from the launcher's environment.
pub(crate) fn place_host_max() -> Result<u32, Error> {
    bounded_count(PLACE_HOST_MAX, 64, 1, 1_048_576)
}

/// `fleet.place.host_retained_max` from the launcher's environment.
pub(crate) fn place_host_retained_max() -> Result<u32, Error> {
    bounded_count(PLACE_HOST_RETAINED_MAX, 64, 1, 1_048_576)
}

/// `fleet.place.batch` from the launcher's environment.
pub(crate) fn place_batch() -> Result<u32, Error> {
    bounded_count(PLACE_BATCH, 64, 1, 1024)
}

/// `fleet.control.head_clients` from the launcher's environment.
pub(crate) fn control_head_clients() -> Result<u32, Error> {
    bounded_count(CONTROL_HEAD_CLIENTS, 64, 1, 4096)
}

/// `fleet.control.background` from the launcher's environment.
pub(crate) fn control_background() -> Result<u32, Error> {
    bounded_count(CONTROL_BACKGROUND, 1, 1, 64)
}

/// `fleet.control.cold_heads_per_s` from the launcher's environment.
pub(crate) fn control_cold_heads_per_s() -> Result<u32, Error> {
    bounded_count(CONTROL_COLD_HEADS_PER_S, 10, 0, 1000)
}

/// `fleet.horizon.time_reserve_ms` from the launcher's environment.
pub(crate) fn horizon_time_reserve_ms() -> Result<u32, Error> {
    bounded_count(HORIZON_TIME_RESERVE_MS, 10_000, 1, 600_000)
}

/// `fleet.score.window_s` from the launcher's environment.
pub(crate) fn score_window_s() -> Result<u32, Error> {
    bounded_count(SCORE_WINDOW_S, 3600, 60, 86_400)
}

#[cfg(test)]
mod tests {
    use super::parse_bounded_count;

    #[test]
    fn place_count_enforces_host_max_and_batch_bounds() {
        for (key, default, min, max, valid) in [
            ("fleet.place.host_max", 64, 1, 1_048_576, 1_048_576),
            ("fleet.place.host_retained_max", 64, 1, 1_048_576, 1_048_576),
            ("fleet.place.batch", 64, 1, 1024, 2),
            ("fleet.control.head_clients", 64, 1, 4096, 128),
            ("fleet.control.background", 1, 1, 64, 8),
            ("fleet.control.cold_heads_per_s", 10, 0, 1000, 0),
            ("fleet.score.window_s", 3600, 60, 86_400, 300),
        ] {
            assert_eq!(
                parse_bounded_count(key, None, default, min, max).unwrap(),
                default
            );
            assert_eq!(
                parse_bounded_count(key, Some(""), default, min, max).unwrap(),
                default
            );
            assert_eq!(
                parse_bounded_count(key, Some(&min.to_string()), default, min, max).unwrap(),
                min
            );
            assert_eq!(
                parse_bounded_count(key, Some(&valid.to_string()), default, min, max).unwrap(),
                valid
            );
            assert_eq!(
                parse_bounded_count(key, Some(&max.to_string()), default, min, max).unwrap(),
                max
            );
            let over = (max + 1).to_string();
            let mut bads: Vec<&str> = vec![over.as_str(), "-1", "abc", "64x"];
            if min > 0 {
                bads.push("0");
            }
            for bad in bads {
                let err = parse_bounded_count(key, Some(bad), default, min, max).unwrap_err();
                assert_eq!(
                    err.to_string(),
                    format!("{key} accepts {min} through {max}")
                );
            }
        }
    }
}
