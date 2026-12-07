//! Attach the founder's Places under the launcher lifetime lock. Every source writer
//! remains pinned until all children have verified and the Catalog commits the batch.
use super::{
    aws_endpoint::{EndpointClass, endpoint_class},
    bucket::Coordinates,
    installed, store_process,
};
use crate::{
    launcher,
    launcher::session::Wire,
    operator::{self, Answer, Ask},
    sealed_store::{self, FLEET_WORKER, Vault},
};
use hirsel_core_ids::hex;
use hirsel_core_net::{
    host_envelope::PrivateBytes,
    secret_rights::{self, BUCKET_WRITER},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

type Error = Box<dyn std::error::Error>;
const PHASE: &str = "HIRSEL_FLEET_BUCKET_PHASE";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    coordinates: Coordinates,
    #[serde(deserialize_with = "Option::deserialize")]
    expected_bucket_owner: Option<String>,
    attachment: String,
    places: Vec<u64>,
    recipients: Vec<Recipient>,
}
#[derive(Eq, PartialEq, Serialize, Deserialize)]
struct Recipient {
    node: u64,
    recipient: String,
}

fn profile(dir: &Path) -> PathBuf {
    dir.join("fleet-bucket")
}
fn pending(dir: &Path) -> PathBuf {
    dir.join("fleet-bucket-pending")
}
fn plan(dir: &Path) -> Result<Plan, Error> {
    Ok(serde_json::from_reader(File::open(dir.join("plan"))?)?)
}
fn put(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    let (_, staged) = tmp.into_parts();
    hirsel_host_tools::durable_publish(&staged, path)?;
    staged.keep().map(drop).map_err(|e| e.error)
}
fn coordinates(uri: &str) -> Result<Coordinates, Error> {
    let region = env::var("AWS_REGION")
        .or_else(|_| env::var("AWS_DEFAULT_REGION"))
        .ok();
    let endpoint = env::var("AWS_ENDPOINT_URL_S3")
        .or_else(|_| env::var("AWS_ENDPOINT_URL"))
        .ok();
    Ok(Coordinates::fleet(
        uri,
        endpoint.as_deref(),
        region.as_deref(),
    )?)
}

/// Refuse an owner selection the endpoint cannot carry, before any phase runs.
fn check_owner_binding(location: &Coordinates, owner: Option<&str>) -> Result<(), Error> {
    match (endpoint_class(&location.endpoint, &location.region), owner) {
        (EndpointClass::Aws, Some(_)) | (EndpointClass::Other, None) => Ok(()),
        (EndpointClass::Aws, None) => Err(format!(
            "{} is an AWS endpoint, which requires --expected-bucket-owner ACCOUNT",
            location.endpoint
        )
        .into()),
        (EndpointClass::Other, Some(_)) => Err(format!(
            "{} is not an AWS endpoint, so it takes no --expected-bucket-owner",
            location.endpoint
        )
        .into()),
        (EndpointClass::Refused, _) => Err(format!(
            "{} is under an AWS domain in no recognised S3 endpoint form for region {}",
            location.endpoint, location.region
        )
        .into()),
    }
}

#[derive(Serialize, Deserialize)]
struct Credential<'a> {
    #[serde(rename = "AccessKeyId")]
    access: &'a str,
    #[serde(rename = "SecretAccessKey")]
    key: &'a str,
    #[serde(rename = "Token")]
    token: &'a str,
    #[serde(rename = "Expiration")]
    expiration: &'a str,
}

impl<'a> Credential<'a> {
    fn parse(raw: &'a [u8]) -> Result<Self, Error> {
        let cred: Self = serde_json::from_slice(raw)?;
        if cred.access.is_empty() || cred.key.is_empty() {
            return Err("the sealed Fleet credential needs an access key and secret".into());
        }
        if cred.expiration == "never" && cred.token.is_empty() {
            return Ok(cred);
        }
        let expiry = hirsel_core_net::credential_expiration_ns(cred.expiration.as_bytes())
            .ok_or("invalid expiration in the sealed Fleet credential")?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        if u128::from(expiry) <= now.as_nanos() {
            return Err("the sealed Fleet credential has expired".into());
        }
        Ok(cred)
    }
}

pub(crate) fn bucket_access_key(material: &[u8]) -> io::Result<&str> {
    Credential::parse(material)
        .map(|credential| credential.access)
        .map_err(|_| io::Error::other("invalid or expired sealed archive credential"))
}

fn provision(state: &Path, stage: &Path) -> Result<(), Error> {
    let vault = Vault::at(state);
    if !state.join("sealed/host").try_exists()? {
        let recovery = env::var("HIRSEL_FLEET_RECOVERY_RECIPIENT")
            .map_err(|_| "initialize the host with hirsel secret init --recovery-recipient HEX, or supply HIRSEL_FLEET_RECOVERY_RECIPIENT")?;
        let key = hex::decode(&recovery)
            .and_then(|b| b.try_into().ok())
            .ok_or("invalid recovery recipient")?;
        vault.init(key)?;
    }
    let installed = state.join("sealed/values").join(FLEET_WORKER);
    if installed.try_exists()? {
        let bytes = fs::read(installed)?;
        Credential::parse(&vault.open_envelope(FLEET_WORKER, &bytes)?)?;
        return Ok(put(&stage.join("credential"), &bytes)?);
    }
    let access = env::var("AWS_ACCESS_KEY_ID")?;
    let key = env::var("AWS_SECRET_ACCESS_KEY")?;
    let token = env::var("AWS_SESSION_TOKEN").unwrap_or_default();
    let expiry = if token.is_empty() {
        "never".to_owned()
    } else {
        env::var("AWS_CREDENTIAL_EXPIRATION")
            .map_err(|_| "session credentials require AWS_CREDENTIAL_EXPIRATION")?
    };
    let bytes = PrivateBytes::new(serde_json::to_vec(&serde_json::json!({
        "AccessKeyId":access,"SecretAccessKey":key,"Token":token,"Expiration":expiry,
    }))?);
    Credential::parse(&bytes)?;
    let sealed = sealed_store::encrypt(FLEET_WORKER, 1, &vault.recipient()?, &bytes)?;
    vault.open_envelope(FLEET_WORKER, &sealed)?;
    Ok(put(&stage.join("credential"), &sealed)?)
}

/// The `fleet.bucket.*` settings the launcher reads from its own environment when no Fleet
/// Bucket is attached, and hands the Fleet controller as bucket rights: each setting, the
/// launcher's name for it (none for the key, which is the file [`CONTROLLER_KEY`]), and what
/// it holds. docs/operator-settings.md is generated from these lines.
pub(crate) const CONTROLLER_SETTINGS: [(&str, &str, &str); 6] = [
    (
        "fleet.bucket.endpoint",
        "HIRSEL_FLEET_BUCKET_ENDPOINT",
        "No default. The S3 endpoint URL of the bucket the Fleet's Places live in. Unset, the Fleet has no bucket: the controller reads no Place's head, every move is refused NoHead, and the other fleet.bucket settings are not read. A Fleet with an attached Fleet Bucket (`hirsel fleet bucket`) reads none of them: the controller's bucket is that one, with its sealed worker credential.",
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
    (
        "fleet.bucket.access",
        "HIRSEL_FLEET_BUCKET_ACCESS",
        "No default. The access key ID the controller signs head reads with. With an endpoint set, omission refuses the start with `Missing(\"fleet.bucket.access\")`.",
    ),
    (
        "fleet.bucket.key",
        "",
        "No default. The secret access key, read from the file `bucket.key` in the controller's `STATE/identity` and never from the environment or a Fleet link. With an endpoint set, a missing or empty file refuses the start with `Missing(\"fleet.bucket.key\")`.",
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

/// The file of `STATE` that holds the `fleet.bucket.key` secret access key.
pub(crate) const CONTROLLER_KEY: &str = "identity/bucket.key";

/// The sealed source name the controller's credential carries when the launcher's own
/// `fleet.bucket.*` settings name its bucket.
const CONTROLLER_KEY_SOURCE: &str = "fleet_bucket_key";

/// The bucket a Fleet controller reads Place heads from: its endpoint, region, bucket and
/// prefix, and its credential's sealed source name and material.
pub(crate) struct ControllerBucket {
    pub(crate) fields: [String; 4],
    pub(crate) source: &'static str,
    pub(crate) material: PrivateBytes,
}

/// The Fleet controller's bucket: the attached Fleet Bucket with the sealed worker
/// credential, or else the launcher's own [`CONTROLLER_SETTINGS`] with the key in
/// [`CONTROLLER_KEY`]. None when neither names a bucket; a refusal names the first missing
/// setting.
pub(crate) fn controller_bucket(state: &Path) -> Result<Option<ControllerBucket>, Error> {
    let dir = profile(state);
    if dir.try_exists()? {
        let c = plan(&dir)?.coordinates;
        let material = Vault::at(state).resolve(FLEET_WORKER)?;
        Credential::parse(&material)?;
        return Ok(Some(ControllerBucket {
            fields: [c.endpoint, c.region, c.bucket, c.prefix],
            source: FLEET_WORKER,
            material,
        }));
    }
    let setting = |at: usize| {
        env::var(CONTROLLER_SETTINGS[at].1)
            .ok()
            .filter(|v| !v.is_empty())
    };
    let missing = |at: usize| format!("Missing(\"{}\")", CONTROLLER_SETTINGS[at].0);
    let Some(endpoint) = setting(0) else {
        return Ok(None);
    };
    let region = setting(1).ok_or_else(|| missing(1))?;
    let bucket = setting(2).ok_or_else(|| missing(2))?;
    let prefix = setting(3).unwrap_or_default();
    let access = setting(4).ok_or_else(|| missing(4))?;
    let raw = match fs::read(state.join(CONTROLLER_KEY)) {
        Ok(bytes) => zeroize::Zeroizing::new(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e.into()),
    };
    let key = std::str::from_utf8(&raw)
        .map_err(|_| missing(5))?
        .trim_end_matches(['\r', '\n']);
    if key.is_empty() {
        return Err(missing(5).into());
    }
    let material = serde_json::to_vec(&Credential {
        access: &access,
        key,
        token: "",
        expiration: "never",
    })?;
    Ok(Some(ControllerBucket {
        fields: [endpoint, region, bucket, prefix],
        source: CONTROLLER_KEY_SOURCE,
        material: material.into(),
    }))
}

fn client(state: &Path, verb: &str) -> Result<Command, Error> {
    let helper = installed("fleet_ask")?;
    let mut c = crate::child_env::command(&helper, crate::child_env::Kind::Helper);
    c.current_dir(state).args([verb, "json"]);
    hirsel_launch::services(&helper)?.direct(&mut c)?;
    Ok(c)
}

fn recipients(state: &Path) -> Result<Vec<Recipient>, Error> {
    let output = client(state, "bucket-recipients")?.output()?;
    if !output.status.success() {
        return Err("Fleet worker recipient preflight failed".into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn random_id() -> Result<[u8; 16], Error> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut id = [0; 16];
    SystemRandom::new()
        .fill(&mut id)
        .map_err(|_| "cannot allocate Bucket attachment ID")?;
    Ok(id)
}

fn sources(state: &Path) -> Result<Answer, Error> {
    let mut conn = operator::connect(state)?;
    conn.send(&Ask::BucketSources)?;
    match conn.recv()? {
        Some(answer @ Answer::BucketSources(_)) => Ok(answer),
        Some(Answer::Error(_, why)) => Err(why.into()),
        _ => Err("expected the Catalog's Bucket source inventory".into()),
    }
}

fn prepare(state: &Path, location: Coordinates, owner: Option<&str>) -> Result<(), Error> {
    if profile(state).try_exists()? {
        return matches_uri(&profile(state), &location);
    }
    let dir = pending(state);
    if dir.try_exists()? {
        return matches_uri(&dir, &location);
    }
    let inventory = sources(state)?;
    let workers = recipients(state)?;
    let Answer::BucketSources(rows) = &inventory else {
        unreachable!()
    };
    let stage = tempfile::Builder::new()
        .prefix(".bucket-")
        .tempdir_in(state)?;
    provision(state, stage.path())?;
    let p = Plan {
        coordinates: location,
        expected_bucket_owner: owner.map(str::to_owned),
        attachment: hex::encode(&random_id()?),
        places: vec![0; rows.len()],
        recipients: workers,
    };
    put(&stage.path().join("plan"), &serde_json::to_vec(&p)?)?;
    put(&stage.path().join("inventory"), &inventory.encode())?;
    hirsel_host_tools::durable_publish(stage.path(), &dir)?;
    Ok(())
}
fn matches_uri(dir: &Path, location: &Coordinates) -> Result<(), Error> {
    if plan(dir)?.coordinates != *location {
        return Err("the Fleet already selected different Bucket coordinates".into());
    }
    Ok(())
}

fn tool(
    source: &File,
    work: &Path,
    p: &Plan,
    material: &PrivateBytes,
    verb: &str,
) -> Result<(Command, store_process::SecretPipe), Error> {
    let mut c = store_process::command("bucket_tool", source, &File::open(work)?)?;
    let cred = Credential::parse(material)?;
    // The sealed key pair reaches the helper as its writer credential right, never its
    // environment.
    let document = secret_rights::credential_document(
        cred.access.as_bytes(),
        cred.key.as_bytes(),
        cred.token.as_bytes(),
        cred.expiration.as_bytes(),
    )
    .ok_or("the sealed Fleet credential holds a quote, backslash, control or non-ASCII byte")?;
    let pipe = store_process::attach_rights(
        &mut c,
        store_process::BUCKET_TOOL_RIGHTS,
        vec![store_process::bucket_right(BUCKET_WRITER, document)],
    )?;
    p.coordinates.configure(&mut c, "BUCKET_TOOL_CHILD");
    c.env("BUCKET_TOOL_CHILD_LEVEL", "bucket")
        .env("BUCKET_TOOL_SOURCE_PLACE_ENDPOINT", "")
        .env("BUCKET_TOOL_HOST_STREAM_ENDPOINT", "")
        .arg(verb);
    Ok((c, pipe))
}

fn stage_workers(
    state: &Path,
    workers: &[Recipient],
    material: &PrivateBytes,
) -> Result<(), Error> {
    let dir = state.join("identity/bucket-workers");
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    for worker in workers {
        let recipient: [u8; 32] = hex::decode(&worker.recipient)
            .and_then(|b| b.try_into().ok())
            .ok_or("invalid Fleet worker recipient")?;
        put(
            &dir.join(format!("{}-{}", worker.node, hex::encode(&recipient))),
            &sealed_store::encrypt(FLEET_WORKER, 1, &recipient, material)?,
        )?;
    }
    File::open(state.join("identity"))?.sync_all()?;
    Ok(())
}

struct Writers(Vec<Child>);
impl Drop for Writers {
    fn drop(&mut self) {
        for child in &mut self.0 {
            drop(child.stdin.take());
        }
        for child in &mut self.0 {
            let _ = child.wait();
        }
    }
}

fn held_roster(state: &Path, writers: &mut Writers) -> Result<Vec<Recipient>, Error> {
    let helper = installed("fleet_control")?;
    let mut cmd = crate::child_env::command(&helper, crate::child_env::Kind::Helper);
    cmd.current_dir(state)
        .arg("--hold-worker-roster")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    hirsel_launch::services(&helper)?.direct(&mut cmd)?;
    writers.0.push(cmd.spawn()?);
    let mut line = Vec::new();
    BufReader::new(writers.0.last_mut().unwrap().stdout.take().unwrap())
        .read_until(b'\n', &mut line)?;
    Ok(serde_json::from_slice(&line)?)
}

fn cutover(state: &Path, recovering: bool) -> Result<(), Error> {
    let _exclusive = launcher::lock(state)?;
    if profile(state).try_exists()? {
        return Ok(());
    }
    let dir = pending(state);
    let catalog = state.join("catalog");
    let status = {
        let lock = File::open(catalog.join("LOCK"))?;
        lock.try_lock()?;
        store_process::desk_command(&File::open(&catalog)?)?
            .arg("fleet-status")
            .output()?
    };
    if !status.status.success() {
        return Err("cannot read the Catalog attachment".into());
    }
    let id = std::str::from_utf8(&status.stdout)?.trim();
    if id == "directory" && recovering {
        fs::remove_dir_all(&dir)?;
        File::open(state)?.sync_all()?;
        return Ok(());
    }
    let mut p = plan(&dir)?;
    let vault = Vault::at(state);
    let sealed = fs::read(dir.join("credential"))?;
    let material = vault.open_envelope(FLEET_WORKER, &sealed)?;
    if id == "directory" {
        let Answer::BucketSources(rows) = Answer::decode(&fs::read(dir.join("inventory"))?)? else {
            return Err("invalid stored Bucket inventory".into());
        };
        if rows.len() != p.places.len() {
            return Err("invalid stored Place allocation".into());
        }
        let mut writers = Writers(Vec::new());
        p.recipients = held_roster(state, &mut writers)?;
        let mut selected = std::collections::BTreeSet::new();
        while selected.len() < rows.len() {
            let place = u64::from_le_bytes(random_id()?[..8].try_into()?);
            if place != 0 {
                selected.insert(place);
            }
        }
        p.places = selected.into_iter().collect();
        put(&dir.join("plan"), &serde_json::to_vec(&p)?)?;
        for (i, (row, place)) in rows.iter().zip(&p.places).enumerate() {
            // A Directory group's Store is its group directory (launch.md "Group directories").
            let source = crate::launcher::group_dir::open_existing(state, &row.group.name)?;
            let (mut command, pipe) = tool(&source, &dir, &p, &material, "fleet-copy")?;
            command
                .arg(i.to_string())
                .arg(place.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let child = store_process::spawn_with_rights(command, Some(pipe))?;
            writers.0.push(child);
            let mut answer = String::new();
            BufReader::new(writers.0.last_mut().unwrap().stdout.take().unwrap())
                .read_line(&mut answer)?;
            if answer != "verified\n" {
                return Err(format!("could not verify Bucket child for {}", row.group.name).into());
            }
        }
        let credential_path = state.join("sealed/values").join(FLEET_WORKER);
        if credential_path.try_exists()? && fs::read(credential_path)? != sealed {
            return Err("the sealed Fleet credential changed during cutover".into());
        }
        launcher::code_publication::publish_bucket_sources(
            state,
            &launcher::session::Seat {
                endpoint: p.coordinates.endpoint.clone(),
                region: p.coordinates.region.clone(),
                bucket: p.coordinates.bucket.clone(),
                prefix: format!("{}code/", p.coordinates.prefix),
            },
            &material,
            &rows,
        )?;
        let (mut command, pipe) =
            tool(&File::open(&catalog)?, &dir, &p, &material, "fleet-commit")?;
        command.arg(&p.attachment);
        if !store_process::spawn_with_rights(command, Some(pipe))?
            .wait()?
            .success()
        {
            return Err("Catalog refused the Bucket cutover".into());
        }
    } else if id != p.attachment {
        return Err("Catalog owns another Bucket attachment".into());
    }
    let credential_path = state.join("sealed/values").join(FLEET_WORKER);
    if credential_path.try_exists()? {
        if fs::read(credential_path)? != sealed {
            return Err(
                "the installed Fleet credential differs from the verified credential".into(),
            );
        }
    } else {
        vault.install(FLEET_WORKER, &sealed, false)?;
    }
    stage_workers(state, &p.recipients, &material)?;
    hirsel_host_tools::durable_publish(&dir, &profile(state))?;
    Ok(())
}

fn finish(state: &Path) -> Result<(), Error> {
    let dir = profile(state);
    let p = plan(&dir)?;
    if !client(state, "bucket-founder")?.status()?.success() {
        return Err("the controller could not enroll the founder's Catalog".into());
    }
    for (i, _) in p.places.iter().enumerate() {
        let status = client(state, "bucket-open")?
            .stdin(File::open(dir.join(format!("child-{i}")))?)
            .status()?;
        if !status.success() {
            return Err("Bucket published; repeat the command to resume the restored seat".into());
        }
    }
    Ok(())
}

// Recovery may discard an uncommitted attachment before retrying its coordinates.
// Check the enrolled owner before recovery touches the plan or stops the service.
// An enrollment whose owner selection its endpoint does not fit was made before
// the AWS-endpoint rule; no retry of `fleet bucket` can repair it.
const PREDATES_RULE: &str = "this Fleet bucket enrollment predates the AWS-endpoint rule; \
redeploy the host with fresh state and enroll the bucket again";

fn check_enrollment(state: &Path, owner: Option<&str>) -> Result<(), Error> {
    if state.join("fleet/enrollment").try_exists()? {
        return Err("only a founder can enroll a Fleet bucket".into());
    }
    for dir in [profile(state), pending(state)] {
        if !dir.try_exists()? {
            continue;
        }
        let enrolled = plan(&dir)?;
        let enrolled_owner = enrolled.expected_bucket_owner.as_deref();
        if check_owner_binding(&enrolled.coordinates, enrolled_owner).is_err() {
            return Err(PREDATES_RULE.into());
        }
        if enrolled_owner != owner {
            return Err("the Fleet already enrolled a different expected bucket owner".into());
        }
    }
    Ok(())
}

fn systemctl(action: &str) -> Result<(), Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let mut c = Command::new("/usr/bin/systemctl");
    c.args([action, "hirsel.service"]);
    if action == "stop" {
        c.args([
            "hirsel-http.socket",
            "hirsel-https.socket",
            "hirsel-quic.socket",
        ]);
    }
    if !c.status()?.success() {
        return Err(format!("systemctl {action} hirsel.service failed").into());
    }
    Ok(())
}

/// The command running `hirsel` (`exe`) as the maintenance phase `name`: the operator's
/// S3 names and nothing else of its environment, and the host's sealing key directory.
pub(crate) fn phase_command(exe: &Path, uri: &str, owner: Option<&str>, name: &str) -> Command {
    let mut command = crate::child_env::command(exe, crate::child_env::Kind::FleetPhase);
    command.args(["fleet", "bucket", uri]);
    if let Some(owner) = owner {
        command.args(["--expected-bucket-owner", owner]);
    }
    command
        .env("XDG_CONFIG_HOME", launcher::up::KEY_CONFIG)
        .env(PHASE, name);
    command
}

pub(crate) fn run(state: &Path, uri: &str, owner: Option<&str>) -> Result<(), Error> {
    if owner.is_some_and(|s| s.len() != 12 || !s.bytes().all(|b| b.is_ascii_digit())) {
        return Err("--expected-bucket-owner requires a 12-digit AWS account ID".into());
    }
    let where_to = coordinates(uri)?;
    check_owner_binding(&where_to, owner)?;
    if let Some(phase) = env::var_os(PHASE) {
        operator::check_state(state)?;
        check_enrollment(state, owner)?;
        return match phase.to_str() {
            Some("preflight") => prepare(state, where_to, owner),
            Some("commit") => cutover(state, false),
            Some("recover") => cutover(state, true),
            Some("open") => finish(state),
            Some("control") => super::control_bucket::publish(state, &where_to),
            _ => Err("invalid Fleet maintenance phase".into()),
        };
    }
    if state != Path::new(launcher::up::STATE) || operator::operator_uid() != 0 {
        return Err("run sudo hirsel fleet bucket on the founder's installed host service".into());
    }
    let meta = fs::symlink_metadata(state)?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err("the founder state is not private".into());
    }
    let guard = File::open(state)?;
    guard
        .try_lock()
        .map_err(|_| "another Bucket cutover is in progress")?;
    check_enrollment(state, owner)?;
    let exe = hirsel_host_tools::compiler_executable()?;
    let phase = |name| -> Result<(), Error> {
        let status = phase_command(&exe, uri, owner, name)
            .uid(meta.uid())
            .gid(meta.gid())
            .status()?;
        if !status.success() {
            return Err(format!("Fleet Bucket {name} failed").into());
        }
        Ok(())
    };
    let offline = |name| -> Result<(), Error> {
        let switched = systemctl("stop").and_then(|_| phase(name));
        let restarted = systemctl("start");
        restarted?;
        switched
    };
    if pending(state).try_exists()? {
        offline("recover")?;
    }
    phase("preflight")?;
    if !profile(state).try_exists()? {
        offline("commit")?;
    }
    phase("open")?;
    if super::control_bucket::requested(state)? {
        offline("control")?;
    }
    print!("{}", describe(&profile(state))?);
    Ok(())
}

/// The committed attachment as `fleet bucket` reports it.
pub(crate) fn describe(dir: &Path) -> Result<String, Error> {
    let p = plan(dir)?;
    let c = &p.coordinates;
    let owner = p.expected_bucket_owner.as_deref();
    Ok(format!(
        "attachment {}\nbucket s3://{}/{}  endpoint {}  region {}\nexpected owner {}\n",
        p.attachment,
        c.bucket,
        c.prefix,
        c.endpoint,
        c.region,
        owner.unwrap_or("none"),
    ))
}

#[cfg(test)]
mod tests {
    use super::{Coordinates, check_enrollment, check_owner_binding, parse_bounded_count};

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

    // Enrollment refuses an owner selection the endpoint cannot carry, on the endpoint
    // `fleet bucket` stores and sends to s3.
    #[test]
    fn enrollment_requires_the_owner_exactly_on_aws() {
        let owner = Some("012345678901");
        for (endpoint, region, selected, admitted) in [
            ("https://s3.nl-ams.scw.cloud", "nl-ams", None, true),
            ("https://s3.nl-ams.scw.cloud", "nl-ams", owner, false),
            (
                "https://s3.us-east-1.amazonaws.com",
                "us-east-1",
                None,
                false,
            ),
            (
                "https://s3.us-east-1.amazonaws.com",
                "us-east-1",
                owner,
                true,
            ),
            (
                "https://S3.EU-WEST-1.AMAZONAWS.COM.:443/",
                "eu-west-1",
                owner,
                true,
            ),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                owner,
                true,
            ),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                None,
                false,
            ),
            (
                "https://s3-fips.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                owner,
                false,
            ),
            ("https://s3.notamazonaws.com", "us-east-1", None, true),
            (
                "https://s3.us-east-1.amazonaws.com:",
                "us-east-1",
                owner,
                true,
            ),
            // Loopback HTTP is not an AWS endpoint for enrollment, unlike s3's refusal.
            ("http://127.0.0.1:7700", "us-east-1", None, true),
            ("http://127.0.0.1:7700", "us-east-1", owner, false),
        ] {
            let location = Coordinates::fleet("s3://bucket/fleet", Some(endpoint), Some(region))
                .unwrap_or_else(|_| panic!("{endpoint}"));
            assert_eq!(
                check_owner_binding(&location, selected).is_ok(),
                admitted,
                "{endpoint} {selected:?}"
            );
        }
    }

    // Resuming an AWS enrollment requires the owner already selected, before any phase runs.
    #[test]
    fn resuming_requires_the_enrolled_owner() {
        let state = tempfile::tempdir().unwrap();
        let profile = state.path().join("fleet-bucket");
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(
            profile.join("plan"),
            br#"{"coordinates":{"endpoint":"https://s3.us-east-1.amazonaws.com","region":"us-east-1","bucket":"b","prefix":"fleet/"},"expected_bucket_owner":"012345678901","attachment":"11111111111111111111111111111111","places":[],"recipients":[]}"#,
        )
        .unwrap();
        assert!(check_enrollment(state.path(), Some("012345678901")).is_ok());
        for other in [Some("012345678902"), None] {
            let refused = check_enrollment(state.path(), other).unwrap_err();
            assert!(
                refused
                    .to_string()
                    .contains("different expected bucket owner")
            );
        }
        // An AWS enrollment saved with no owner, before the rule: no retry can repair it.
        std::fs::write(
            profile.join("plan"),
            br#"{"coordinates":{"endpoint":"https://s3.us-east-1.amazonaws.com","region":"us-east-1","bucket":"b","prefix":"fleet/"},"expected_bucket_owner":null,"attachment":"11111111111111111111111111111111","places":[],"recipients":[]}"#,
        )
        .unwrap();
        for retry in [Some("012345678901"), None] {
            let refused = check_enrollment(state.path(), retry).unwrap_err();
            assert!(
                refused
                    .to_string()
                    .contains("predates the AWS-endpoint rule")
            );
        }
    }
}
