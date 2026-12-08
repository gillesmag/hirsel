//! Unprivileged multi-node local Fleet dev (`hirsel fleet dev`, 9426 / SPEC 9424 §5.2 & §11.8).
//!
//! Layout under `STATE` (project-relative `<project>/.hirsel/fleet-dev` by default, or
//! `HIRSEL_STATE`, or `--state DIR` — never `$HOME`):
//! - `STATE/runtime.json` — Rivet-style PID-reuse-safe ownership stamp (`pid`, `boot_id`,
//!   `start_time_ticks`, `endpoint`, `canonical_root`).
//! - `STATE/fleet-dev.sock` — local Unix control socket for `status`, `stop`, `reset`, and
//!   A6 whole-Fleet `snapshot`/`fork`/`rewind` over the shared `local_bucket`.
//! - `STATE/bucket/` — single shared persistent loopback `local_bucket` root (`index/`, `blobs/`, `tmp/`).
//! - `STATE/control/` — control role coordinates (`control/` rw + whole-bucket read/inspect).
//! - `STATE/restore/` — restore role coordinates (`place/` & `code/` read-only).
//! - `STATE/nodes/<N>/` — per-node root with `places/<P>/<incarnation>/`, `node.json`
//!   (worker role credentials, `objects_cache_bytes: 0`, short stop/lost thresholds), and
//!   `runtime.json`.
use crate::launcher::place_dir::PlaceDirs;
use crate::launcher::runtime_stamp::{live_owner, wait_for_owner_exit};
use hirsel_cli_args::{FleetOption, Request};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod daemon;
#[cfg(test)]
mod laws;

pub(crate) use daemon::{
    DaemonReply, DaemonRpc, DaemonStart, FleetDevDaemon, LocalBucketProcess, probe_daemon,
    reset_state, send_rpc,
};

pub(crate) const STATE_ENV: &str = "HIRSEL_STATE";
pub(crate) const LOCAL_BUCKET_BIN_ENV: &str = "HIRSEL_LOCAL_BUCKET_BIN";
pub(crate) const PROJECT_STATE_REL: &str = ".hirsel/fleet-dev";
pub(crate) const CONTROL_SOCKET: &str = "fleet-dev.sock";
pub(crate) const DEFAULT_DRAIN_WAIT: Duration = Duration::from_secs(5);
pub(crate) const RPC_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const DEFAULT_NODES: u64 = 2;
pub(crate) const DEFAULT_BUCKET_NAME: &str = "fleet-dev";
pub(crate) const JOURNAL_PREFIX: &str = "journals/";
pub(crate) const DEFAULT_REGION: &str = "us-east-1";
pub(crate) const DEFAULT_RECOVER_DAYS: u32 = 7;
pub(crate) const DEFAULT_PLACE_HOST_MAX: u64 = 256;
pub(crate) const DEFAULT_STOP_GRACE_MS: u64 = 500;
pub(crate) const DEFAULT_LOST_THRESHOLD_MS: u64 = 2_000;
pub(crate) const DEFAULT_IDLE_MS: u64 = 5_000;

pub type Error = Box<dyn std::error::Error>;

/// Pure config-only local Fleet profile (VERIFIED-PROSPECT-SYNTHESIS §4 item 7):
/// expresses local dev solely through production configuration overrides — `objects_cache_bytes`
/// pinned to 0 on loopback, short stop/lost/idle thresholds, `fleet.place.host_max = 256`,
/// `fleet.bucket.recover_days = 7` (no waiver), and zero `if dev` storage branches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LocalFleetProfile {
    pub nodes: u64,
    pub(crate) bucket_name: String,
    pub(crate) aws_region: String,
    pub port: u16,
    pub fsync: bool,
    pub(crate) objects_cache_bytes: u64,
    pub(crate) warmup_budget_bytes: u64,
    pub(crate) stop_grace_ms: u64,
    pub(crate) lost_threshold_ms: u64,
    pub idle_ms: u64,
    pub(crate) place_host_max: u64,
    pub(crate) recover_days: u32,
    pub(crate) store_share_bytes: Option<u64>,
    pub(crate) handler_bytes: Option<u64>,
    pub(crate) max_connections: Option<u64>,
}

impl LocalFleetProfile {
    fn bucket_limits(&self) -> [(&'static str, Option<u64>); 3] {
        [
            ("store_share_bytes", self.store_share_bytes),
            ("handler_bytes", self.handler_bytes),
            ("max_connections", self.max_connections),
        ]
    }
}

impl Default for LocalFleetProfile {
    fn default() -> Self {
        Self {
            nodes: DEFAULT_NODES,
            bucket_name: DEFAULT_BUCKET_NAME.to_owned(),
            aws_region: DEFAULT_REGION.to_owned(),
            port: 0,
            fsync: true,
            objects_cache_bytes: 0,
            warmup_budget_bytes: 0,
            stop_grace_ms: DEFAULT_STOP_GRACE_MS,
            lost_threshold_ms: DEFAULT_LOST_THRESHOLD_MS,
            idle_ms: DEFAULT_IDLE_MS,
            place_host_max: DEFAULT_PLACE_HOST_MAX,
            recover_days: DEFAULT_RECOVER_DAYS,
            store_share_bytes: None,
            handler_bytes: None,
            max_connections: None,
        }
    }
}

/// One static two-table prefix grant matching `local_bucket.PrefixGrant` (`FLT-6` L1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoleGrant {
    pub bucket: String,
    pub prefix: String,
    pub read: bool,
    pub write: bool,
    pub delete: bool,
    pub(crate) delete_version: bool,
    pub inspect: bool,
}

/// One static local Fleet role principal (`control`, `worker`, `restore`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoleCredential {
    pub role: String,
    pub access_key_id: String,
    pub(crate) secret_access_key: String,
    pub grants: Vec<RoleGrant>,
}

/// Distinct two-table prefix credentials provisioned once per `STATE` root.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FleetDevCredentials {
    pub control: RoleCredential,
    pub worker: RoleCredential,
    pub restore: RoleCredential,
}

impl FleetDevCredentials {
    pub fn generate(bucket: &str) -> Result<Self, Error> {
        let mut raw = [0u8; 48];
        SystemRandom::new()
            .fill(&mut raw)
            .map_err(|_| "failed to generate local Fleet dev credentials")?;
        let s_ctrl = hirsel_core_ids::hex::encode(&raw[0..16]);
        let s_work = hirsel_core_ids::hex::encode(&raw[16..32]);
        let s_rest = hirsel_core_ids::hex::encode(&raw[32..48]);
        let creds = Self {
            control: RoleCredential {
                role: "control".to_owned(),
                access_key_id: "AKIAFLEETCTRL001".to_owned(),
                secret_access_key: s_ctrl,
                grants: vec![
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: "control/".to_owned(),
                        read: true,
                        write: true,
                        delete: true,
                        delete_version: false,
                        inspect: true,
                    },
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: String::new(),
                        read: true,
                        write: false,
                        delete: false,
                        delete_version: false,
                        inspect: true,
                    },
                ],
            },
            worker: RoleCredential {
                role: "worker".to_owned(),
                access_key_id: "AKIAFLEETWORK001".to_owned(),
                secret_access_key: s_work,
                grants: vec![
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: "place/".to_owned(),
                        read: true,
                        write: true,
                        delete: true,
                        delete_version: false,
                        inspect: false,
                    },
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: JOURNAL_PREFIX.to_owned(),
                        read: true,
                        write: true,
                        delete: true,
                        delete_version: false,
                        inspect: false,
                    },
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: "code/".to_owned(),
                        read: true,
                        write: true,
                        delete: false,
                        delete_version: false,
                        inspect: false,
                    },
                ],
            },
            restore: RoleCredential {
                role: "restore".to_owned(),
                access_key_id: "AKIAFLEETREST001".to_owned(),
                secret_access_key: s_rest,
                grants: vec![
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: "place/".to_owned(),
                        read: true,
                        write: false,
                        delete: false,
                        delete_version: false,
                        inspect: false,
                    },
                    RoleGrant {
                        bucket: bucket.to_owned(),
                        prefix: "code/".to_owned(),
                        read: true,
                        write: false,
                        delete: false,
                        delete_version: false,
                        inspect: false,
                    },
                ],
            },
        };
        creds.validate()?;
        Ok(creds)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        let [control, worker, restore] = self.all();
        for (a, b) in [(control, worker), (control, restore), (worker, restore)] {
            if a.access_key_id == b.access_key_id || a.secret_access_key == b.secret_access_key {
                return Err(
                    "Fleet dev roles (control, worker, restore) must use distinct credentials"
                        .into(),
                );
            }
        }
        if self
            .worker
            .grants
            .iter()
            .any(|g| g.delete_version || g.inspect)
        {
            return Err(
                "worker role must never hold delete_version or inspect rights (§12.3)".into(),
            );
        }
        if self
            .restore
            .grants
            .iter()
            .any(|g| g.write || g.delete || g.delete_version)
        {
            return Err("restore role must be read-only".into());
        }
        if self.control.grants.iter().any(|g| g.delete_version) {
            return Err("control role must never hold delete_version rights (§12.1)".into());
        }
        Ok(())
    }

    pub fn all(&self) -> [&RoleCredential; 3] {
        [&self.control, &self.worker, &self.restore]
    }
}

/// Per-node persisted config file (`STATE/nodes/<N>/node.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NodeConfig {
    pub(crate) node_id: u64,
    pub state_dir: String,
    pub(crate) places_dir: String,
    pub(crate) bucket_endpoint: String,
    pub(crate) bucket_name: String,
    pub(crate) aws_region: String,
    pub role: String,
    pub access_key_id: String,
    pub(crate) objects_cache_bytes: u64,
    pub(crate) warmup_budget_bytes: u64,
    pub(crate) stop_grace_ms: u64,
    pub(crate) lost_threshold_ms: u64,
    pub idle_ms: u64,
    pub(crate) place_host_max: u64,
}

/// Status returned by `hirsel fleet dev status` and daemon RPCs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClusterStatus {
    pub running: bool,
    pub reused: bool,
    pub pid: u32,
    pub(crate) canonical_root: String,
    pub(crate) control_socket: String,
    pub(crate) bucket_endpoint: String,
    pub(crate) bucket_port: u16,
    pub(crate) bucket_name: String,
    pub(crate) aws_region: String,
    pub fsync: bool,
    pub(crate) objects_cache_bytes: u64,
    pub nodes: Vec<NodeConfig>,
    pub roles: Vec<String>,
}

/// Resolve the local Fleet dev state root:
/// 1. Explicit `--state DIR`
/// 2. `HIRSEL_STATE` environment variable (if non-empty)
/// 3. Project-relative `<project_root>/.hirsel/fleet-dev` (walking up from `cwd` for
///    `hirsel.hcfg` or `.git`, falling back to `<cwd>/.hirsel/fleet-dev`).
///
/// Never defaults to `$HOME`, `~/.hirsel`, or `$XDG_STATE_HOME`.
pub(crate) fn resolve_state_root(
    explicit: Option<&str>,
    cwd: &Path,
    env_state: Option<&str>,
) -> io::Result<PathBuf> {
    if let Some(raw) = explicit.filter(|s| !s.is_empty()) {
        return std::path::absolute(Path::new(raw));
    }
    if let Some(raw) = env_state.filter(|s| !s.is_empty()) {
        return std::path::absolute(Path::new(raw));
    }
    let abs_cwd = std::path::absolute(cwd)?;
    let mut cur = abs_cwd.as_path();
    let project_root = loop {
        if cur.join("hirsel.hcfg").is_file() || cur.join(".git").exists() {
            break cur;
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break abs_cwd.as_path(),
        }
    };
    Ok(project_root.join(PROJECT_STATE_REL))
}

/// Returns true if `endpoint` targets a loopback host (`127.0.0.0/8`, `::1`, `localhost`).
pub(crate) fn is_loopback_endpoint(endpoint: &str) -> bool {
    let rest = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
        .unwrap_or(endpoint);
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Enforce the `objects-cache=0` invariant (VERIFIED-PROSPECT-SYNTHESIS §4 item 7):
/// - Any loopback S3 endpoint (`local_bucket`) MUST have `objects_cache_bytes == 0` and
///   `warmup_budget_bytes == 0`.
/// - Even for non-loopback endpoints, enabling `objects_cache` on the same filesystem
///   (`st_dev`) as `bucket_root` is forbidden.
/// - `recover_days` must be `1..=3650` (G-84: no waiver).
/// - `nodes` must be `>= 1`.
pub(crate) fn validate_profile(
    profile: &LocalFleetProfile,
    endpoint: &str,
    cache_dir: Option<&Path>,
    bucket_root: Option<&Path>,
) -> Result<(), Error> {
    for (name, value) in profile.bucket_limits() {
        if value == Some(0) {
            return Err(format!("{name} must be positive").into());
        }
    }
    if profile.nodes == 0 {
        return Err("--nodes must be at least 1".into());
    }
    if profile.bucket_name.is_empty() {
        return Err("bucket_name must not be empty".into());
    }
    if !(1..=3650).contains(&profile.recover_days) {
        return Err("fleet.bucket.recover_days must be 1..=3650 (no waiver)".into());
    }
    if is_loopback_endpoint(endpoint) {
        require_cache_off(profile.objects_cache_bytes, profile.warmup_budget_bytes)?;
    }
    if (profile.objects_cache_bytes != 0 || profile.warmup_budget_bytes != 0)
        && let (Some(cdir), Some(broot)) = (cache_dir, bucket_root)
        && let (Ok(cm), Ok(bm)) = (fs::metadata(cdir), fs::metadata(broot))
        && cm.dev() == bm.dev()
    {
        return Err(
            "objects-cache=0 invariant violated: objects_cache cannot live on the same filesystem as local_bucket"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn require_cache_off(objects: u64, warmup: u64) -> Result<(), Error> {
    if objects != 0 || warmup != 0 {
        return Err(
            "objects-cache=0 invariant violated: objects_cache_bytes and warmup_budget_bytes must be 0 against loopback local_bucket"
                .into(),
        );
    }
    Ok(())
}

fn write_json_durable<T: Serialize>(path: &Path, value: &T, mode: u32) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("path has no parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(mode))?;
    serde_json::to_writer_pretty(&mut staged, value)?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    let (_, staged_path) = staged.into_parts();
    hirsel_durable_publish::durable_publish(&staged_path, path)?;
    staged_path.keep()?;
    Ok(())
}

pub(crate) fn load_or_create_credentials(
    state: &Path,
    bucket: &str,
) -> Result<FleetDevCredentials, Error> {
    let path = state.join("credentials.json");
    if path.is_file() {
        let raw = fs::read(&path)?;
        let creds: FleetDevCredentials = serde_json::from_slice(&raw)?;
        creds.validate()?;
        return Ok(creds);
    }
    let creds = FleetDevCredentials::generate(bucket)?;
    write_json_durable(&path, &creds, 0o600)?;
    Ok(creds)
}

/// Prepare `STATE/nodes/<N>/` with `PlaceDirs` (`STATE/nodes/<N>/places/<P>/<incarnation>/`),
/// `STATE/control/`, and `STATE/restore/` from the config-only `LocalFleetProfile`.
pub(crate) fn prepare_node_layout(
    state: &Path,
    profile: &LocalFleetProfile,
    creds: &FleetDevCredentials,
    bucket_endpoint: &str,
) -> Result<Vec<NodeConfig>, Error> {
    let bucket_dir = state.join("bucket");
    fs::create_dir_all(&bucket_dir)?;
    let control_dir = state.join("control");
    fs::create_dir_all(&control_dir)?;
    let restore_dir = state.join("restore");
    fs::create_dir_all(&restore_dir)?;
    let nodes_root = state.join("nodes");
    fs::create_dir_all(&nodes_root)?;

    validate_profile(
        profile,
        bucket_endpoint,
        Some(&nodes_root),
        Some(&bucket_dir),
    )?;

    write_json_durable(&state.join("profile.json"), profile, 0o600)?;
    write_json_durable(
        &control_dir.join("control.json"),
        &serde_json::json!({
            "role": creds.control.role,
            "access_key_id": creds.control.access_key_id,
            "bucket_endpoint": bucket_endpoint,
            "bucket_name": profile.bucket_name,
            "aws_region": profile.aws_region,
            "recover_days": profile.recover_days,
            "place_host_max": profile.place_host_max,
        }),
        0o600,
    )?;
    write_json_durable(
        &restore_dir.join("restore.json"),
        &serde_json::json!({
            "role": creds.restore.role,
            "access_key_id": creds.restore.access_key_id,
            "bucket_endpoint": bucket_endpoint,
            "bucket_name": profile.bucket_name,
            "aws_region": profile.aws_region,
        }),
        0o600,
    )?;

    let mut configs = Vec::with_capacity(profile.nodes as usize);
    for node_id in 1..=profile.nodes {
        let node_dir = nodes_root.join(node_id.to_string());
        fs::create_dir_all(&node_dir)?;
        let _places = PlaceDirs::open(&node_dir)?;
        let canonical_node = node_dir.canonicalize()?;
        let places_dir = canonical_node.join("places");
        let cfg = NodeConfig {
            node_id,
            state_dir: canonical_node.display().to_string(),
            places_dir: places_dir.display().to_string(),
            bucket_endpoint: bucket_endpoint.to_owned(),
            bucket_name: profile.bucket_name.clone(),
            aws_region: profile.aws_region.clone(),
            role: creds.worker.role.clone(),
            access_key_id: creds.worker.access_key_id.clone(),
            objects_cache_bytes: profile.objects_cache_bytes,
            warmup_budget_bytes: profile.warmup_budget_bytes,
            stop_grace_ms: profile.stop_grace_ms,
            lost_threshold_ms: profile.lost_threshold_ms,
            idle_ms: profile.idle_ms,
            place_host_max: profile.place_host_max,
        };
        write_json_durable(&node_dir.join("node.json"), &cfg, 0o600)?;
        configs.push(cfg);
    }
    Ok(configs)
}

pub(crate) fn find_local_bucket_binary() -> Result<PathBuf, Error> {
    if let Ok(raw) = std::env::var(LOCAL_BUCKET_BIN_ENV)
        && !raw.is_empty()
    {
        let p = PathBuf::from(&raw);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("{LOCAL_BUCKET_BIN_ENV} points to missing file {raw}").into());
    }
    if let Ok(path) = crate::operator_cli::installed("local_bucket")
        && path.is_file()
    {
        return Ok(path);
    }
    Err(format!(
        "local_bucket helper binary not found in installation libexec/hirsel/local_bucket (or set {LOCAL_BUCKET_BIN_ENV})"
    )
    .into())
}

fn print_status(status: &ClusterStatus) {
    println!(
        "fleet dev: {} (pid {}, {})",
        if status.reused { "reused" } else { "running" },
        status.pid,
        status.canonical_root
    );
    println!(
        "  bucket: {} (name={}, region={}, fsync={}, objects-cache={})",
        status.bucket_endpoint,
        status.bucket_name,
        status.aws_region,
        status.fsync,
        status.objects_cache_bytes
    );
    println!("  roles: {}", status.roles.join(", "));
    for node in &status.nodes {
        println!(
            "  node {}: state={} places={}",
            node.node_id, node.state_dir, node.places_dir
        );
    }
}

/// CLI entrypoint for `hirsel fleet dev [start|status|stop|reset|snapshot|fork|rewind]`.
pub fn run(invocation: Request<FleetOption>) -> Result<(), Error> {
    let mut explicit_state: Option<String> = None;
    let mut nodes: Option<u64> = None;
    let mut port: Option<u16> = None;
    let mut profile = LocalFleetProfile::default();
    let positive = |name, raw: String| -> Result<u64, Error> {
        raw.parse::<u64>()
            .ok()
            .filter(|&value| value > 0)
            .ok_or_else(|| format!("{name} expects a positive u64").into())
    };
    let mut no_fsync = false;
    let mut json = false;
    for opt in invocation.options {
        match opt {
            FleetOption::FleetState(dir) => explicit_state = Some(dir),
            FleetOption::FleetNodes(raw) => {
                let n: u64 = raw.parse().map_err(|_| "--nodes expects a positive u64")?;
                if n == 0 {
                    return Err("--nodes must be at least 1".into());
                }
                nodes = Some(n);
            }
            FleetOption::FleetPort(raw) => {
                let p: u16 = raw.parse().map_err(|_| "--port expects a u16 port")?;
                port = Some(p);
            }
            FleetOption::FleetStoreShareBytes(raw) => {
                profile.store_share_bytes = Some(positive("--store-share-bytes", raw)?);
            }
            FleetOption::FleetHandlerBytes(raw) => {
                profile.handler_bytes = Some(positive("--handler-bytes", raw)?);
            }
            FleetOption::FleetMaxConnections(raw) => {
                profile.max_connections = Some(positive("--max-connections", raw)?);
            }
            FleetOption::FleetNoFsync => no_fsync = true,
            FleetOption::Json => json = true,
            other => return Err(format!("unsupported option for fleet dev: {other:?}").into()),
        }
    }
    let cwd = std::env::current_dir()?;
    let env_state = std::env::var(STATE_ENV).ok();
    let state = resolve_state_root(explicit_state.as_deref(), &cwd, env_state.as_deref())?;

    let mut args = Vec::new();
    if let Some(first) = invocation.positional {
        args.push(first);
    }
    args.extend(invocation.arguments);

    use hirsel_cli_output::{ContractMode, Effect};
    let sub = args.first().map(String::as_str).unwrap_or("start");
    if sub != "start"
        && profile
            .bucket_limits()
            .iter()
            .any(|(_, value)| value.is_some())
    {
        return Err("local bucket capacity flags require fleet dev start".into());
    }
    let envelope = || {
        let mut env = crate::operator_cli::helper_output::envelope("fleet dev");
        if sub == "status" {
            env.contract = ContractMode::Read;
        }
        env
    };
    let respond = |payload: serde_json::Value, message: &str, effect: Effect| {
        if json {
            let mut env = envelope();
            env.set_result(payload);
            env.set_outcome("Completed", effect);
            env.render(true);
        } else {
            println!("{message}");
        }
        Ok(())
    };
    let status = |status: ClusterStatus| -> Result<(), Error> {
        if json {
            let mut env = envelope();
            if sub != "status" && !status.reused {
                env.set_outcome("Stopped", Effect::Committed);
            }
            env.set_result(serde_json::to_value(status)?);
            env.render(true);
        } else {
            print_status(&status);
        }
        Ok(())
    };
    match sub {
        "start" => {
            if let Some(n) = nodes {
                profile.nodes = n;
            }
            if let Some(p) = port {
                profile.port = p;
            }
            if no_fsync {
                profile.fsync = false;
                eprintln!(
                    "fleet dev: WARNING --no-fsync enabled (dev-only opt-out; durability relaxed)"
                );
            }
            let bin = find_local_bucket_binary()?;
            match FleetDevDaemon::start_or_reuse(&state, profile, &bin, DEFAULT_DRAIN_WAIT)? {
                DaemonStart::Reused(current) => status(current),
                DaemonStart::Started(daemon) => {
                    let current = daemon.status();
                    if !json {
                        print_status(&current);
                    }
                    daemon.serve()?;
                    if json {
                        status(current)?;
                    }
                    Ok(())
                }
            }
        }
        "status" => {
            let Some(stamp) = live_owner(&state)? else {
                return respond(
                    serde_json::json!({"running": false, "state": state}),
                    &format!("fleet dev: stopped ({})", state.display()),
                    Effect::None,
                );
            };
            match send_rpc(&stamp.endpoint, &DaemonRpc::Status)? {
                DaemonReply::Status(st) => status(st),
                DaemonReply::Error { message } => Err(message.into()),
                _ => Err("unexpected daemon reply to status".into()),
            }
        }
        "stop" => {
            let Some(stamp) = live_owner(&state)? else {
                return respond(
                    serde_json::json!({"running": false, "state": state}),
                    &format!("fleet dev: already stopped ({})", state.display()),
                    Effect::None,
                );
            };
            match send_rpc(&stamp.endpoint, &DaemonRpc::Stop)? {
                DaemonReply::Ok { .. } => {
                    if !wait_for_owner_exit(&stamp, DEFAULT_DRAIN_WAIT)? {
                        return Err(format!(
                            "fleet dev pid {} did not exit within {}ms",
                            stamp.pid,
                            DEFAULT_DRAIN_WAIT.as_millis()
                        )
                        .into());
                    }
                    respond(
                        serde_json::json!({"running": false, "state": state}),
                        &format!("fleet dev: stopped ({})", state.display()),
                        Effect::Committed,
                    )
                }
                DaemonReply::Error { message } => Err(message.into()),
                _ => Err("unexpected daemon reply to stop".into()),
            }
        }
        "reset" => {
            reset_state(&state, DEFAULT_DRAIN_WAIT)?;
            respond(
                serde_json::json!({"running": false, "state": state}),
                &format!("fleet dev: reset ({})", state.display()),
                Effect::Committed,
            )
        }
        "snapshot" => {
            let name = args
                .get(1)
                .ok_or("fleet dev snapshot requires NAME")?
                .clone();
            let stamp = live_owner(&state)?
                .ok_or("fleet dev is not running; start it before taking a snapshot")?;
            match send_rpc(&stamp.endpoint, &DaemonRpc::Snapshot { name })? {
                DaemonReply::Ok { message } => respond(
                    serde_json::json!({"message": message}),
                    &message,
                    Effect::Committed,
                ),
                DaemonReply::Error { message } => Err(message.into()),
                _ => Err("unexpected daemon reply to snapshot".into()),
            }
        }
        "fork" => {
            let from = args
                .get(1)
                .ok_or("fleet dev fork requires FROM TO")?
                .clone();
            let to = args
                .get(2)
                .ok_or("fleet dev fork requires FROM TO")?
                .clone();
            let stamp = live_owner(&state)?
                .ok_or("fleet dev is not running; start it before forking")?;
            match send_rpc(&stamp.endpoint, &DaemonRpc::Fork { from, to })? {
                DaemonReply::Ok { message } => respond(
                    serde_json::json!({"message": message}),
                    &message,
                    Effect::Committed,
                ),
                DaemonReply::Error { message } => Err(message.into()),
                _ => Err("unexpected daemon reply to fork".into()),
            }
        }
        "rewind" => {
            let name = args
                .get(1)
                .ok_or("fleet dev rewind requires NAME")?
                .clone();
            let stamp = live_owner(&state)?
                .ok_or("fleet dev is not running; start it before rewinding")?;
            match send_rpc(&stamp.endpoint, &DaemonRpc::Rewind { name })? {
                DaemonReply::Ok { message } => respond(
                    serde_json::json!({"message": message}),
                    &message,
                    Effect::Committed,
                ),
                DaemonReply::Error { message } => Err(message.into()),
                _ => Err("unexpected daemon reply to rewind".into()),
            }
        }
        other => Err(format!(
            "unknown fleet dev subcommand {other:?} (expected start, status, stop, reset, snapshot, fork, rewind)"
        )
        .into()),
    }
}
