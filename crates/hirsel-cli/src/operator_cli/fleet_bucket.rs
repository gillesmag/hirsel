//! Attach the founder's Places under the launcher lifetime lock. Every source writer
//! remains pinned until all children have verified and the Catalog commits the batch.
use super::{archive::Coordinates, installed, store_process};
use crate::{
    launcher,
    launcher::session::Wire,
    operator::{self, Answer, Ask},
    sealed_store::{self, FLEET_WORKER, Vault},
};
use hirsel_core_ids::hex;
use hirsel_core_net::{
    host_envelope::PrivateBytes,
    secret_rights::{self, SecretRight},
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
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(path.parent().unwrap())?.sync_all()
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

/// Whether an enrolled endpoint takes the `x-amz-expected-bucket-owner` binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndpointClass {
    /// An AWS S3 service host: the expected owner is required.
    Aws,
    /// Any host outside the AWS domains: the expected owner has no meaning there.
    Other,
    /// A host under an AWS domain in no recognised form.
    Refused,
}

/// The one AWS-endpoint rule, an exact copy of s3 1.0.7's `endpoint_class`
/// (SPEC.md "Lifecycle inspection › AWS endpoints"). Lifecycle inspection uses
/// path-style addressing (`style: Path` in `platform-archive-lifecycle.hirsel`), so
/// the host it connects to is the endpoint host, a dotted bucket never joins it, and
/// the virtual-only acceleration hosts are refused.
/// The endpoint is the canonical form `Coordinates::fleet` stores, which is the
/// URL s3 receives; its scheme is HTTPS or loopback HTTP. One deliberate difference:
/// s3 refuses any non-HTTPS endpoint, but loopback HTTP is `Other` here so a drill
/// enrolls with no owner, and `describe` reports its inspection unavailable.
fn endpoint_class(endpoint: &str, aws_region: &str) -> EndpointClass {
    let Some((scheme, authority)) = endpoint.split_once("://") else {
        return EndpointClass::Refused;
    };
    let authority = authority.split('/').next().unwrap_or_default();
    // An empty port (`host:`) is the default port (RFC 3986 §6.2.3), not an explicit one.
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, "")) => (host, None),
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if !under_aws_suffix(host) {
        return EndpointClass::Other;
    }
    if scheme == "https" && port.is_none() && aws_service_host(host, aws_region) {
        EndpointClass::Aws
    } else {
        EndpointClass::Refused
    }
}

fn ends_in_label(host: &[u8], suffix: &[u8]) -> bool {
    host.len() >= suffix.len()
        && host[host.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        && (host.len() == suffix.len() || host[host.len() - suffix.len() - 1] == b'.')
}

// Any host under an AWS DNS suffix, compared without case and trailing dots.
fn under_aws_suffix(host: &str) -> bool {
    let host = host.trim_end_matches('.').as_bytes();
    ends_in_label(host, b"amazonaws.com") || ends_in_label(host, b"amazonaws.com.cn")
}

fn aws_region_name(region: &str) -> bool {
    (1..=32).contains(&region.len())
        && !region.starts_with('-')
        && !region.ends_with('-')
        && region
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

// The service-host grammar for a path-style request: the configured host is the
// service host itself.
fn aws_service_host(host: &str, region: &str) -> bool {
    if !aws_region_name(region) {
        return false;
    }
    let china = region.starts_with("cn-");
    let suffix = if china {
        ".amazonaws.com.cn"
    } else {
        ".amazonaws.com"
    };
    let Some(label) = host.strip_suffix(suffix) else {
        return false;
    };
    if !china && (label == "s3" || label == "s3-external-1") {
        return region == "us-east-1";
    }
    // Acceleration is virtual-hosted only, so path style refuses it.
    if !china && (label == "s3-accelerate" || label == "s3-accelerate.dualstack") {
        return false;
    }
    let forms: &[&str] = if china {
        &["s3.", "s3-", "s3.dualstack."]
    } else {
        &[
            "s3.",
            "s3-",
            "s3.dualstack.",
            "s3-fips.",
            "s3-fips.dualstack.",
        ]
    };
    forms
        .iter()
        .any(|form| label.strip_prefix(form) == Some(region))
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

#[derive(Deserialize)]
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

pub(crate) fn inspection_scope(
    state: &Path,
) -> Result<Option<operator::ArchiveInspectionScope>, Error> {
    let dir = profile(state);
    if !dir.try_exists()? || Vault::at(state).worker_attached()? {
        return Ok(None);
    }
    let p = plan(&dir)?;
    let attachment = hex::decode(&p.attachment)
        .filter(|id| id.len() == 16)
        .ok_or("invalid founder Bucket attachment ID")?;
    let c = p.coordinates;
    Ok(Some(operator::ArchiveInspectionScope {
        attachment,
        coordinates: operator::BucketCoordinates {
            endpoint: c.endpoint,
            aws_region: c.region,
            name: c.bucket,
            prefix: c.prefix,
        },
        expected_owner: p.expected_bucket_owner,
    }))
}

pub(crate) fn controller_right(
    state: &Path,
    cmd: &mut Command,
) -> Result<Option<SecretRight>, Error> {
    let dir = profile(state);
    if !dir.try_exists()? {
        return Ok(None);
    }
    let p = plan(&dir)?;
    let raw = Vault::at(state).resolve(FLEET_WORKER)?;
    let cred = Credential::parse(&raw)?;
    let c = p.coordinates;
    cmd.env("HIRSEL_FLEET_BUCKET_NAME", c.bucket)
        .env("HIRSEL_FLEET_BUCKET_ENDPOINT", c.endpoint)
        .env("HIRSEL_FLEET_BUCKET_REGION", c.region)
        .env("HIRSEL_FLEET_BUCKET_PREFIX", c.prefix)
        .env("HIRSEL_FLEET_BUCKET_ACCESS", cred.access)
        .env("HIRSEL_FLEET_BUCKET_TOKEN", cred.token);
    Ok(Some(SecretRight {
        label: secret_rights::label(secret_rights::FLEET_CONTROLLER, 0),
        policy: "kdf".into(),
        material: cred.key.as_bytes().to_vec().into(),
    }))
}

fn client(state: &Path, verb: &str) -> Result<Command, Error> {
    let helper = installed("fleet_ask")?;
    let mut c = Command::new(&helper);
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
    fs::rename(stage.path(), &dir)?;
    File::open(state)?.sync_all()?;
    Ok(())
}
fn matches_uri(dir: &Path, location: &Coordinates) -> Result<(), Error> {
    if plan(dir)?.coordinates != *location {
        return Err("the Fleet already selected different Bucket coordinates".into());
    }
    Ok(())
}

fn tool(
    source: &Path,
    work: &Path,
    p: &Plan,
    material: &PrivateBytes,
    verb: &str,
) -> Result<Command, Error> {
    let mut c = store_process::command("bucket_tool", &File::open(source)?, &File::open(work)?)?;
    let cred = Credential::parse(material)?;
    p.coordinates.configure(&mut c, "HIRSEL_CHILD");
    c.env("HIRSEL_CHILD_SECRET", cred.key)
        .env("HIRSEL_CHILD_ACCESS", cred.access)
        .env("HIRSEL_CHILD_TOKEN", cred.token)
        .env("HIRSEL_CHILD_LEVEL", "bucket")
        .env("HIRSEL_ARCHIVE_PARENT", "")
        .env("HIRSEL_ARCHIVE_SECRET", "unused")
        .env("HIRSEL_SOURCE_PLACE_ENDPOINT", "")
        .env("HIRSEL_HOST_STREAM_ENDPOINT", "")
        .arg(verb);
    Ok(c)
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
    let mut cmd = Command::new(&helper);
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
            let child = tool(Path::new(&row.directory), &dir, &p, &material, "fleet-copy")?
                .arg(i.to_string())
                .arg(place.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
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
        if !tool(&catalog, &dir, &p, &material, "fleet-commit")?
            .arg(&p.attachment)
            .status()?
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
    fs::rename(&dir, profile(state))?;
    File::open(state)?.sync_all()?;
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
        let mut command = Command::new(&exe);
        command.args(["fleet", "bucket", uri]);
        if let Some(owner) = owner {
            command.args(["--expected-bucket-owner", owner]);
        }
        let status = command
            .uid(meta.uid())
            .gid(meta.gid())
            .env("XDG_CONFIG_HOME", launcher::up::KEY_CONFIG)
            .env(PHASE, name)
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
        "attachment {}\nbucket s3://{}/{}  endpoint {}  region {}\nexpected owner {}\nlifecycle inspection {}\n",
        p.attachment,
        c.bucket,
        c.prefix,
        c.endpoint,
        c.region,
        owner.unwrap_or("none"),
        match (endpoint_class(&c.endpoint, &c.region), owner) {
            (EndpointClass::Aws, Some(_)) => "bound to the expected owner",
            (EndpointClass::Other, None) if c.endpoint.starts_with("https://") => {
                "with the enrolled credentials; the endpoint takes no expected owner"
            }
            (EndpointClass::Other, None) => "unavailable: lifecycle inspection requires HTTPS",
            _ =>
                "unavailable: this enrollment predates the AWS-endpoint rule; redeploy the host with fresh state and enroll the bucket again",
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        Coordinates, EndpointClass, check_enrollment, check_owner_binding, endpoint_class,
    };

    // s3 1.0.7's lifecycle_classifies_endpoints_by_the_aws_grammar, path style, through
    // the canonical endpoint `Coordinates::fleet` stores: it lowercases the host, drops a
    // trailing dot and the default port, so those spellings reach s3 in canonical form.
    #[test]
    fn endpoint_rule_matches_the_s3_table() {
        use EndpointClass::{Aws, Other, Refused};
        for (endpoint, region, expected) in [
            ("https://s3.us-east-1.amazonaws.com", "us-east-1", Aws),
            ("https://s3-us-west-2.amazonaws.com", "us-west-2", Aws),
            ("https://s3.amazonaws.com", "us-east-1", Aws),
            (
                "https://s3.dualstack.us-east-2.amazonaws.com",
                "us-east-2",
                Aws,
            ),
            (
                "https://s3-fips.us-gov-west-1.amazonaws.com",
                "us-gov-west-1",
                Aws,
            ),
            (
                "https://s3-fips.dualstack.ca-central-1.amazonaws.com",
                "ca-central-1",
                Aws,
            ),
            ("https://s3.cn-north-1.amazonaws.com.cn", "cn-north-1", Aws),
            (
                "https://s3-cn-northwest-1.amazonaws.com.cn",
                "cn-northwest-1",
                Aws,
            ),
            ("https://s3.amazonaws.com", "eu-west-1", Refused),
            ("https://s3.us-west-2.amazonaws.com", "us-east-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com:8443",
                "us-east-1",
                Refused,
            ),
            ("https://S3.US-EAST-1.AMAZONAWS.COM", "us-east-1", Refused),
            ("https://s3.us-east-1.amazonaws.com.", "us-east-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com:443",
                "us-east-1",
                Refused,
            ),
            ("https://s3.us-east-1.amazonaws.com:", "us-east-1", Aws),
            // lifecycle_classifies_the_host_it_connects_to: in path style a dotted bucket
            // such as `s3.us-east-1.amazonaws` does not join the endpoint host `com`.
            ("https://com", "us-east-1", Other),
            ("http://s3.us-east-1.amazonaws.com", "us-east-1", Refused),
            ("https://s3-accelerate.amazonaws.com", "us-west-2", Refused),
            (
                "https://s3-accelerate.dualstack.amazonaws.com",
                "eu-central-1",
                Refused,
            ),
            ("https://s3-accelerate.amazonaws.com", "accelerate", Refused),
            ("https://s3.cn-north-1.amazonaws.com", "cn-north-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com.cn",
                "us-east-1",
                Refused,
            ),
            (
                "https://s3-fips.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                Refused,
            ),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                Aws,
            ),
            ("https://s3-external-1.amazonaws.com", "us-east-1", Aws),
            ("https://s3-external-1.amazonaws.com", "eu-west-1", Refused),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com",
                "cn-north-1",
                Refused,
            ),
            ("https://s3.amazonaws.com.cn", "cn-north-1", Refused),
            (
                "https://s3-accesspoint.us-east-1.amazonaws.com",
                "us-east-1",
                Refused,
            ),
            (
                "https://other.s3.us-east-1.amazonaws.com",
                "us-east-1",
                Refused,
            ),
            ("https://amazonaws.com", "us-east-1", Refused),
            ("https://s3.nl-ams.scw.cloud", "nl-ams", Other),
            ("https://s3.fr-par.scw.cloud", "fr-par", Other),
            ("https://fly.storage.tigris.dev", "auto", Other),
            (
                "https://s3.us-east-1.amazonaws.com.example.test",
                "us-east-1",
                Other,
            ),
            ("https://s3.notamazonaws.com", "us-east-1", Other),
        ] {
            assert_eq!(
                endpoint_class(endpoint, region),
                expected,
                "{endpoint} {region}"
            );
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
