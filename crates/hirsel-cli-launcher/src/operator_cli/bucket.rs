//! Standalone Bucket restore and S3 coordinate helpers. The operator's destination profile
//! identifies the source Place and host stream namespaces, including explicit absence.
use super::{
    finite::{Envelope, Failure},
    pitr::{self, DirectoryId, Point, RestoreInput},
    store_custody, store_process,
};
use hirsel_core_ids::hex;
use hirsel_core_net::secret_rights::{self, BUCKET_READER, BUCKET_WRITER, SecretRight};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    fs::{File, OpenOptions},
    io,
    os::fd::OwnedFd,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::Duration,
};
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "bucket_laws.rs"]
pub(crate) mod laws;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coordinates {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
}

impl Coordinates {
    /// Canonical coordinates supplied by an external Fleet founder.
    pub(super) fn fleet(
        endpoint: &str,
        region: &str,
        bucket: &str,
        path: &str,
    ) -> Result<Self, Failure> {
        let prefix = path.strip_suffix('/').unwrap_or(path);
        if bucket.is_empty()
            || !bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            || path.starts_with('/')
            || path.contains("//")
            || path.contains(['?', '#', '%', '\\'])
            || path.chars().any(char::is_control)
            || prefix.split('/').any(|p| matches!(p, "." | ".."))
        {
            return Err(Failure::input(
                "bucket",
                "invalid Fleet Bucket name or prefix",
            ));
        }
        if region.is_empty()
            || !region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || region.starts_with('-')
            || region.ends_with('-')
        {
            return Err(Failure::input("bucket", "invalid S3 signing region"));
        }
        let endpoint = canonical_endpoint(endpoint).ok_or_else(|| {
            Failure::input("bucket", "expected an HTTPS or loopback HTTP endpoint")
        })?;
        Ok(Self {
            endpoint,
            region: region.into(),
            bucket: bucket.into(),
            prefix: if prefix.is_empty() {
                String::new()
            } else {
                format!("{prefix}/")
            },
        })
    }

    pub fn validate(&self) -> Result<(), Failure> {
        if self.region.is_empty()
            || self.bucket.is_empty()
            || canonical_endpoint(&self.endpoint).is_none()
        {
            return Err(Failure::input(
                "bucket",
                "expected region, bucket and an HTTPS or loopback HTTP endpoint",
            ));
        }
        Ok(())
    }

    /// The coordinates as a child's arguments: endpoint, region, bucket and prefix. An
    /// endpoint with no canonical spelling is empty, which the child refuses.
    pub(super) fn arguments(&self) -> [String; 4] {
        [
            canonical_endpoint(&self.endpoint).unwrap_or_default(),
            self.region.clone(),
            self.bucket.clone(),
            self.prefix.clone(),
        ]
    }

    pub(super) fn configure(&self, cmd: &mut std::process::Command, prefix: &str) {
        // Namespace comparisons use these coordinates too. Equivalent endpoint
        // spellings must identify the same bucket before any child reservation.
        if let Some(endpoint) = canonical_endpoint(&self.endpoint) {
            cmd.env(format!("{prefix}_ENDPOINT"), endpoint);
        }
        for (key, value) in [
            ("REGION", &self.region),
            ("BUCKET", &self.bucket),
            ("PREFIX", &self.prefix),
        ] {
            cmd.env(format!("{prefix}_{key}"), value);
        }
    }
}

fn canonical_endpoint(text: &str) -> Option<String> {
    let (scheme, authority) = text.strip_suffix('/').unwrap_or(text).split_once("://")?;
    let default = match scheme {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    // An empty port (`host:`) is the default port (RFC 3986 §6.2.3).
    let (host, port) = match authority.split_once(':') {
        Some((host, "")) => (host, default),
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (authority, default),
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if port == 0
        || host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || (scheme == "http" && host != "127.0.0.1")
    {
        return None;
    }
    Some(if port == default {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    })
}

/// The key pair an operator supplies for `role` as bucket helper credential right `number`:
/// `{role}_ACCESS_KEY_ID` and `{role}_SECRET_ACCESS_KEY`, and for a temporary credential its
/// `{role}_SESSION_TOKEN` and the RFC 3339 `{role}_SESSION_EXPIRATION` it lapses at. The
/// helper receives it on its secret-rights pipe, never in its environment.
pub(super) fn credentials(role: &str, number: u32) -> Result<SecretRight, Failure> {
    use std::os::unix::ffi::OsStringExt;
    let missing = |field: &str| {
        Failure::blocked(
            hirsel_cli_output::RefusalCode::CredentialsRequired,
            &format!("missing {role}_{field}"),
        )
    };
    let read = |field: &str| {
        Zeroizing::new(
            env::var_os(format!("{role}_{field}"))
                .unwrap_or_default()
                .into_vec(),
        )
    };
    let (access, secret, token) = (
        read("ACCESS_KEY_ID"),
        read("SECRET_ACCESS_KEY"),
        read("SESSION_TOKEN"),
    );
    if secret.is_empty() {
        return Err(missing("SECRET_ACCESS_KEY"));
    }
    if access.is_empty() {
        return Err(missing("ACCESS_KEY_ID"));
    }
    // A static key never expires; a session token lapses when its expiration says.
    let expiration = if token.is_empty() {
        Zeroizing::new(b"never".to_vec())
    } else {
        let expiration = read("SESSION_EXPIRATION");
        if expiration.is_empty() {
            return Err(missing("SESSION_EXPIRATION"));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        if !hirsel_core_net::credential_expiration_ns(&expiration)
            .is_some_and(|at| u128::from(at) > now.as_nanos())
        {
            return Err(Failure::blocked(
                hirsel_cli_output::RefusalCode::CredentialsRequired,
                &format!("invalid or past {role}_SESSION_EXPIRATION"),
            ));
        }
        expiration
    };
    let document = secret_rights::credential_document(&access, &secret, &token, &expiration)
        .ok_or_else(|| {
            Failure::blocked(
                hirsel_cli_output::RefusalCode::CredentialsRequired,
                &format!("{role} credentials hold a quote, backslash, control or non-ASCII byte"),
            )
        })?;
    Ok(store_process::bucket_right(number, document))
}

fn answer(mut cmd: std::process::Command, rights: Vec<SecretRight>) -> Result<Vec<u8>, Failure> {
    use std::process::Stdio;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let pipe = store_process::attach_rights(&mut cmd, store_process::BUCKET_TOOL_RIGHTS, rights)
        .map_err(Failure::io)?;
    let reply = store_process::spawn_with_rights(cmd, Some(pipe))
        .and_then(std::process::Child::wait_with_output)
        .map_err(Failure::io)?;
    if !reply.status.success() {
        let detail = String::from_utf8_lossy(&reply.stderr);
        return Err(match reply.status.code() {
            Some(75 | 103) => Failure::blocked(
                hirsel_cli_output::RefusalCode::ObjectStoreUnavailable,
                &detail,
            ),
            Some(2) => Failure::input("object store", detail),
            _ => Failure::authority(crate::operator::Class::Store, detail.into_owned()),
        });
    }
    Ok(reply.stdout)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetiredSourceProfile {
    pub epoch: u64,
    pub holder: String,
    pub receipt_digest: u64,
    pub receipt_len: u64,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlaceSourceProfile {
    pub place: Coordinates,
    pub code: Coordinates,
    pub checkpoint_signer: String,
    pub checkpoint_deployment: String,
    pub checkpoint_tenant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<RetiredSourceProfile>,
}

impl PlaceSourceProfile {
    pub(super) fn read(path: &Path) -> Result<Self, Failure> {
        super::context::trusted_path(path, crate::operator::operator_uid())?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(Failure::io)?;
        let m = file.metadata().map_err(Failure::io)?;
        if !m.is_file()
            || (m.uid() != 0 && m.uid() != crate::operator::operator_uid())
            || m.mode() & 0o022 != 0
        {
            return Err(Failure::input(
                "from",
                "expected an operator-owned Place configuration",
            ));
        }
        let profile: Self = serde_json::from_reader(file).map_err(|e| Failure::input("from", e))?;
        if profile.place.prefix.is_empty() {
            return Err(Failure::input("from", "expected a Place prefix"));
        }
        profile.place.validate()?;
        profile.code.validate()?;
        if !hex::decode(&profile.checkpoint_signer).is_some_and(|b| b.len() == 32) {
            return Err(Failure::input(
                "from",
                "expected a 32-byte hex checkpoint signer",
            ));
        }
        if let Some(retired) = &profile.retired {
            if retired.epoch < 2 || !hex::decode(&retired.holder).is_some_and(|b| b.len() == 16) {
                return Err(Failure::input(
                    "from",
                    "expected a valid retired Place tombstone pair",
                ));
            }
        }
        Ok(profile)
    }

    /// Sets the Place's coordinates on `cmd` and returns its reader credential right.
    pub(super) fn configure(
        &self,
        cmd: &mut std::process::Command,
    ) -> Result<SecretRight, Failure> {
        cmd.env(
            "BUCKET_TOOL_PLACE_MODE",
            if self.retired.is_some() {
                "retired"
            } else {
                "place"
            },
        );
        self.place.configure(cmd, "BUCKET_TOOL_PLACE");
        self.code.configure(cmd, "BUCKET_TOOL_CODE");
        let reader = credentials("HIRSEL_RESTORE_PLACE", BUCKET_READER)?;
        cmd.env("BUCKET_TOOL_CHECKPOINT_SIGNER", &self.checkpoint_signer)
            .env(
                "BUCKET_TOOL_CHECKPOINT_DEPLOYMENT",
                &self.checkpoint_deployment,
            )
            .env("BUCKET_TOOL_CHECKPOINT_TENANT", &self.checkpoint_tenant);
        if let Some(retired) = &self.retired {
            cmd.env("BUCKET_TOOL_RETIRED_EPOCH", retired.epoch.to_string())
                .env("BUCKET_TOOL_RETIRED_HOLDER", &retired.holder)
                .env(
                    "BUCKET_TOOL_RETIRED_RECEIPT_DIGEST",
                    retired.receipt_digest.to_string(),
                )
                .env(
                    "BUCKET_TOOL_RETIRED_RECEIPT_LEN",
                    retired.receipt_len.to_string(),
                );
        } else {
            cmd.env("BUCKET_TOOL_RETIRED_EPOCH", "")
                .env("BUCKET_TOOL_RETIRED_HOLDER", "")
                .env("BUCKET_TOOL_RETIRED_RECEIPT_DIGEST", "")
                .env("BUCKET_TOOL_RETIRED_RECEIPT_LEN", "");
        }
        Ok(reader)
    }

    pub(super) fn run_directory(
        &self,
        to: &File,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let tmp = tempfile::tempdir().map_err(Failure::io)?;
        let scratch = File::open(tmp.path()).map_err(Failure::io)?;
        let cmd = store_process::command("bucket_tool", to, &scratch).map_err(|e| {
            Failure::blocked(hirsel_cli_output::RefusalCode::Unavailable, &e.to_string())
        })?;
        self.answer_directory(cmd, verb, args)
    }

    fn answer_directory(
        &self,
        mut cmd: std::process::Command,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let reader = self.configure(&mut cmd)?;
        cmd.arg(verb).args(args);
        answer(cmd, vec![reader])
    }
}

pub(crate) fn fetch_code(
    profile: &Path,
    stream: UnixStream,
    timeout: Duration,
) -> io::Result<Child> {
    let profile = PlaceSourceProfile::read(profile).map_err(io::Error::other)?;
    let tmp = tempfile::tempdir()?;
    let scratch = File::open(tmp.path())?;
    let mut cmd = store_process::command("bucket_tool", &scratch, &scratch)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let reader = credentials("HIRSEL_RESTORE_PLACE", BUCKET_READER).map_err(io::Error::other)?;
    profile.code.configure(&mut cmd, "BUCKET_TOOL_CODE");
    let input = OwnedFd::from(stream.try_clone()?);
    let output = OwnedFd::from(stream);
    cmd.arg("fetch-code")
        .arg(timeout.as_millis().to_string())
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output))
        .stderr(Stdio::null());
    let pipe =
        store_process::attach_rights(&mut cmd, store_process::BUCKET_TOOL_RIGHTS, vec![reader])?;
    store_process::spawn_with_rights(cmd, Some(pipe))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Destination {
    pub(super) location: Coordinates,
    level: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    source_place: Option<Coordinates>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    host_stream: Option<Coordinates>,
}

impl Destination {
    pub fn read(path: &Path) -> Result<Self, Failure> {
        super::context::trusted_path(path, crate::operator::operator_uid())?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(Failure::io)?;
        let m = file.metadata().map_err(Failure::io)?;
        if !m.is_file()
            || (m.uid() != 0 && m.uid() != crate::operator::operator_uid())
            || m.mode() & 0o022 != 0
        {
            return Err(Failure::input(
                "to",
                "expected an operator-owned Bucket configuration",
            ));
        }
        let dest: Self = serde_json::from_reader(file).map_err(|e| Failure::input("to", e))?;
        if dest.level.is_empty() || dest.location.prefix.is_empty() {
            return Err(Failure::input(
                "to",
                "expected a level name and exclusive Bucket prefix",
            ));
        }
        dest.location.validate()?;
        for reserved in [&dest.source_place, &dest.host_stream]
            .into_iter()
            .flatten()
        {
            reserved.validate()?;
        }
        Ok(dest)
    }

    pub(crate) fn inspect_adoption(
        &self,
        expected: &crate::operator::BucketCoordinates,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let location = &self.location;
        if location.endpoint != expected.endpoint
            || location.region != expected.aws_region
            || location.bucket != expected.name
            || location.prefix != expected.prefix
        {
            return Err(Failure::input(
                "destination",
                "host Bucket profile differs from receipt",
            ));
        }
        self.run_with(None, None, "inspect-restored-bucket", args)
    }

    pub(super) fn run(
        &self,
        source: Option<&File>,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        self.run_with(source, None, verb, args)
    }

    /// Sets the Bucket's coordinates on `cmd` and returns its writer credential right.
    fn configure_child_env(&self, cmd: &mut std::process::Command) -> Result<SecretRight, Failure> {
        self.location.configure(cmd, "BUCKET_TOOL_CHILD");
        let writer = credentials("HIRSEL_RESTORE_BUCKET", BUCKET_WRITER)?;
        cmd.env("BUCKET_TOOL_CHILD_LEVEL", &self.level);
        for (prefix, coord) in [
            ("BUCKET_TOOL_SOURCE_PLACE", &self.source_place),
            ("BUCKET_TOOL_HOST_STREAM", &self.host_stream),
        ] {
            if let Some(c) = coord {
                c.configure(cmd, prefix);
            } else {
                cmd.env(format!("{prefix}_ENDPOINT"), "");
            }
        }
        Ok(writer)
    }

    pub(super) fn run_sealed_backup(
        &self,
        source: &File,
        custody: &Path,
        pointer: Option<&str>,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let tmp = tempfile::tempdir().map_err(Failure::io)?;
        let scratch = File::open(tmp.path()).map_err(Failure::io)?;
        store_custody::run_bucket_open(
            source,
            &scratch,
            custody,
            pointer,
            |cmd| self.configure_child_env(cmd),
            verb,
            args,
        )
    }

    pub(super) fn run_with(
        &self,
        source: Option<&File>,
        place: Option<&PlaceSourceProfile>,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let tmp = tempfile::tempdir().map_err(Failure::io)?;
        let scratch = File::open(tmp.path()).map_err(Failure::io)?;
        let backup = source.unwrap_or(&scratch);
        let cmd = store_process::command("bucket_tool", backup, &scratch).map_err(|e| {
            Failure::blocked(hirsel_cli_output::RefusalCode::Unavailable, &e.to_string())
        })?;
        self.answer_with(cmd, place, verb, args)
    }

    fn answer_with(
        &self,
        mut cmd: std::process::Command,
        place: Option<&PlaceSourceProfile>,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let mut rights = vec![self.configure_child_env(&mut cmd)?];
        if let Some(place) = place {
            rights.push(place.configure(&mut cmd)?);
        } else {
            cmd.env("BUCKET_TOOL_PLACE_MODE", "");
        }
        cmd.arg(verb).args(args);
        answer(cmd, rights)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct BucketPlan {
    #[serde(flatten)]
    input: RestoreInput,
    destination: Destination,
    point: Point,
    pub(super) attempt: String,
}

pub fn plan(
    source: &Path,
    custody: PathBuf,
    pointer: Option<String>,
    destination: &Path,
    target: &[String],
    attempt: String,
) -> Result<BucketPlan, Failure> {
    let dest = Destination::read(destination)?;
    let from = pitr::source_dir(source)?;
    let bytes =
        dest.run_sealed_backup(&from, &custody, pointer.as_deref(), "plan-bucket", target)?;
    Ok(BucketPlan {
        input: RestoreInput::Backup {
            source: source.into(),
            source_id: DirectoryId::read(&from)?,
            custody,
            pointer,
        },
        destination: dest,
        point: serde_json::from_slice(&bytes).map_err(Failure::damaged)?,
        attempt,
    })
}

pub fn plan_place(
    place: PlaceSourceProfile,
    destination: &Path,
    target: &[String],
    attempt: String,
) -> Result<BucketPlan, Failure> {
    let dest = Destination::read(destination)?;
    let bytes = dest.run_with(None, Some(&place), "plan-bucket", target)?;
    Ok(BucketPlan {
        input: RestoreInput::Place {
            place_source: place,
        },
        destination: dest,
        point: serde_json::from_slice(&bytes).map_err(Failure::damaged)?,
        attempt,
    })
}

impl BucketPlan {
    pub(super) fn held(&self, digest: &str, env: &mut Envelope) {
        let id = format!("store/{}", self.attempt);
        let source_val = match &self.input {
            RestoreInput::Backup { source, .. } => json!(source),
            RestoreInput::Place { place_source } => json!(place_source),
        };
        env.set_target(json!({"kind":"bucket","destination":self.destination.location}));
        env.set_operation(json!({"kind":"store","id":id,"request_id":self.attempt}));
        env.set_result(json!({"plan_digest":digest,"source":source_val,"destination":self.destination,"attempt":self.attempt,"point":self.point}));
        env.next = vec![hirsel_cli_output::next_op_decide(
            id,
            Some(digest.to_owned()),
        )];
        env.set_outcome("AwaitDecision", hirsel_cli_output::Effect::None);
    }

    pub(super) fn observe(&self) -> Result<Option<Value>, Failure> {
        let mut args = self.point.pinned();
        args.extend([
            self.attempt.clone(),
            self.point.version.clone(),
            self.point.at_ms.clone(),
        ]);
        let bytes = self.destination.run(None, "observe-bucket", &args)?;
        let child = std::str::from_utf8(&bytes)
            .map_err(Failure::damaged)?
            .trim();
        if child == "pending" {
            return Ok(None);
        }
        Ok(Some(self.receipt(child)?))
    }
    fn receipt(&self, child: &str) -> Result<Value, Failure> {
        let mut receipt = self
            .point
            .receipt(child, &self.attempt, &self.destination.location)?;
        receipt["level"] = json!(self.destination.level);
        Ok(receipt)
    }
    pub(super) fn publish(&self) -> Result<Value, Failure> {
        let mut args = self.point.pinned();
        args.push(self.attempt.clone());
        let bytes = match &self.input {
            RestoreInput::Backup {
                source,
                source_id,
                custody,
                pointer,
            } => {
                let from = pitr::source_dir(source)?;
                if *source_id != DirectoryId::read(&from)? {
                    return Err(Failure::input("from", "source identity changed"));
                }
                self.destination.run_sealed_backup(
                    &from,
                    custody,
                    pointer.as_deref(),
                    "publish-bucket",
                    &args,
                )?
            }
            RestoreInput::Place { place_source } => {
                self.destination
                    .run_with(None, Some(place_source), "publish-bucket", &args)?
            }
        };
        let mut actual: Point = serde_json::from_slice(&bytes).map_err(Failure::damaged)?;
        let child = actual
            .child
            .take()
            .ok_or_else(|| Failure::damaged("Bucket publication returned no child ID"))?;
        if actual != self.point {
            return Err(Failure::damaged(
                "published Bucket boundary differs from approval",
            ));
        }
        self.receipt(&child)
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
    fn parse(raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error>> {
        let cred: Self =
            serde_json::from_slice(raw).map_err(|_| "invalid sealed Fleet credential document")?;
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
        .map_err(|_| io::Error::other("invalid or expired sealed Fleet credential"))
}
