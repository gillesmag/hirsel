//! Standalone Bucket restore and S3 coordinate helpers. The operator's destination profile
//! identifies the source Place and host stream namespaces, including explicit absence.
use super::{
    finite::{Envelope, Failure},
    pitr::{self, DirectoryId, Point},
    store_process,
};
use hirsel_core_ids::hex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    fs::{File, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Coordinates {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    #[serde(flatten)]
    pub location: Coordinates,
    pub parent: String,
}

impl Archive {
    pub(super) fn read(path: &Path) -> Result<Self, Failure> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(Failure::io)?;
        if !file.metadata().map_err(Failure::io)?.is_file() {
            return Err(Failure::input(
                "archive",
                "expected an archive descriptor file",
            ));
        }
        let a: Self = serde_json::from_reader(file).map_err(|e| Failure::input("archive", e))?;
        a.location.validate()?;
        if !hex::decode(&a.parent).is_some_and(|b| b.len() == 16) {
            return Err(Failure::input("archive", "expected a 16-byte parent ID"));
        }
        Ok(a)
    }

    pub(super) fn invoke(
        &self,
        scratch: &File,
        verb: &str,
        args: &[String],
        expiry: bool,
    ) -> Result<Value, Failure> {
        let role = if expiry {
            "HIRSEL_ARCHIVE_EXPIRY"
        } else {
            "HIRSEL_ARCHIVE_READ"
        };
        self.invoke_role(scratch, verb, args, role)
    }

    pub(super) fn invoke_role(
        &self,
        work: &File,
        verb: &str,
        args: &[String],
        role: &str,
    ) -> Result<Value, Failure> {
        let mut cmd = store_process::command("archive_tool", work, work)
            .map_err(|e| Failure::blocked("Unavailable", &e.to_string()))?;
        self.configure(&mut cmd, role)?;
        let bytes = answer(cmd.arg(verb).args(args))?;
        serde_json::from_slice(&bytes).map_err(Failure::damaged)
    }

    pub(super) fn configure(
        &self,
        cmd: &mut std::process::Command,
        role: &str,
    ) -> Result<(), Failure> {
        self.location.configure(cmd, "HIRSEL_ARCHIVE");
        cmd.env("HIRSEL_ARCHIVE_PARENT", &self.parent);
        credentials(cmd, "HIRSEL_ARCHIVE", role)
    }
}

impl Coordinates {
    /// The Fleet attachment identity. Only the explicit CLI supplies environment
    /// settings; a founder declaration uses these defaults on every host.
    pub(super) fn fleet(
        uri: &str,
        endpoint: Option<&str>,
        region: Option<&str>,
    ) -> Result<Self, Failure> {
        let key = uri
            .strip_prefix("s3://")
            .ok_or_else(|| Failure::input("bucket", "expected s3://BUCKET[/PREFIX]"))?;
        let (bucket, path) = key.split_once('/').unwrap_or((key, ""));
        let prefix = path.strip_suffix('/').unwrap_or(path);
        if bucket.is_empty()
            || !bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            || key.contains("//")
            || path.contains(['?', '#', '%', '\\'])
            || path.chars().any(char::is_control)
            || prefix.split('/').any(|p| matches!(p, "." | ".."))
        {
            return Err(Failure::input(
                "bucket",
                "invalid Fleet Bucket name or prefix",
            ));
        }
        let region = region.unwrap_or("us-east-1");
        if region.is_empty()
            || !region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || region.starts_with('-')
            || region.ends_with('-')
        {
            return Err(Failure::input("bucket", "invalid S3 signing region"));
        }
        let endpoint = endpoint.map_or_else(
            || {
                let suffix = super::aws_endpoint::partition_of(region).dns_suffix;
                format!("https://s3.{region}.{suffix}")
            },
            str::to_owned,
        );
        let endpoint = canonical_endpoint(&endpoint).ok_or_else(|| {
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

    pub(super) fn validate(&self) -> Result<(), Failure> {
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

pub(super) fn credentials(
    cmd: &mut std::process::Command,
    target: &str,
    role: &str,
) -> Result<(), Failure> {
    for (field, name) in [
        ("SECRET_ACCESS_KEY", "SECRET"),
        ("ACCESS_KEY_ID", "ACCESS"),
        ("SESSION_TOKEN", "TOKEN"),
    ] {
        let value = env::var_os(format!("{role}_{field}")).unwrap_or_default();
        if value.is_empty() && field != "SESSION_TOKEN" {
            return Err(Failure::blocked(
                "CredentialsRequired",
                &format!("missing {role}_{field}"),
            ));
        }
        cmd.env(format!("{target}_{name}"), value);
    }
    Ok(())
}

pub(super) fn answer(cmd: &mut std::process::Command) -> Result<Vec<u8>, Failure> {
    let reply = cmd.output().map_err(Failure::io)?;
    if !reply.status.success() {
        let detail = String::from_utf8_lossy(&reply.stderr);
        return Err(match reply.status.code() {
            Some(75 | 103) => Failure::blocked("ObjectStoreUnavailable", &detail),
            Some(2) => Failure::input("object store", detail),
            _ => Failure::authority(crate::operator::Class::Store, detail.into_owned()),
        });
    }
    Ok(reply.stdout)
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
    pub(crate) fn read(path: &Path) -> Result<Self, Failure> {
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
        self.run(None, None, "inspect-restored-bucket", args)
    }

    pub(super) fn run(
        &self,
        source: Option<&File>,
        src: Option<&Archive>,
        verb: &str,
        args: &[String],
    ) -> Result<Vec<u8>, Failure> {
        let tmp = tempfile::tempdir().map_err(Failure::io)?;
        let scratch = File::open(tmp.path()).map_err(Failure::io)?;
        // Archive coordinates are passed separately. Only stamped backups supply a Directory.
        let backup = source.filter(|_| src.is_none()).unwrap_or(&scratch);
        let mut cmd = store_process::command("bucket_tool", backup, &scratch)
            .map_err(|e| Failure::blocked("Unavailable", &e.to_string()))?;
        self.location.configure(&mut cmd, "HIRSEL_CHILD");
        credentials(&mut cmd, "HIRSEL_CHILD", "HIRSEL_RESTORE_BUCKET")?;
        cmd.env("HIRSEL_CHILD_LEVEL", &self.level);
        for (prefix, coord) in [
            ("HIRSEL_SOURCE_PLACE", &self.source_place),
            ("HIRSEL_HOST_STREAM", &self.host_stream),
        ] {
            if let Some(c) = coord {
                c.configure(&mut cmd, prefix);
            } else {
                cmd.env(format!("{prefix}_ENDPOINT"), "");
            }
        }
        if let Some(a) = src {
            a.configure(&mut cmd, "HIRSEL_ARCHIVE_READ")?;
        } else {
            // The entry takes two sealed grants. A backup or observation needs
            // no archive credential and constructs no source client.
            cmd.env("HIRSEL_ARCHIVE_PARENT", "")
                .env("HIRSEL_ARCHIVE_SECRET", "unused");
        }
        answer(cmd.arg(verb).args(args))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct BucketPlan {
    source: PathBuf,
    source_id: DirectoryId,
    archive: Option<Archive>,
    destination: Destination,
    point: Point,
    pub(super) attempt: String,
}

pub(super) fn plan(
    source: &Path,
    archive: Option<Archive>,
    destination: &Path,
    target: &[String],
    attempt: String,
) -> Result<BucketPlan, Failure> {
    let dest = Destination::read(destination)?;
    let from = pitr::source_handle(source, archive.is_some())?;
    let bytes = dest.run(Some(&from), archive.as_ref(), "plan-bucket", target)?;
    Ok(BucketPlan {
        source: source.into(),
        source_id: DirectoryId::read(&from)?,
        archive,
        destination: dest,
        point: serde_json::from_slice(&bytes).map_err(Failure::damaged)?,
        attempt,
    })
}

impl BucketPlan {
    pub(super) fn held(&self, digest: &str, env: &mut Envelope<'_>) {
        let id = format!("store/{}", self.attempt);
        env.target = json!({"kind":"bucket","destination":self.destination.location});
        env.operation = json!({"kind":"store","id":id,"request_id":self.attempt});
        env.result = json!({"plan_digest":digest,"source":self.source,"destination":self.destination,"attempt":self.attempt,"point":self.point});
        env.next = vec![json!({"method":"op decide","operation":id})];
        env.outcome = json!({"kind":"AwaitDecision","effect":"none"});
    }

    pub(super) fn observe(&self) -> Result<Option<Value>, Failure> {
        let mut args = self.point.pinned();
        args.extend([
            self.attempt.clone(),
            self.point.version.clone(),
            self.point.at_ms.clone(),
        ]);
        let bytes = self.destination.run(None, None, "observe-bucket", &args)?;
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
        let from = pitr::source_handle(&self.source, self.archive.is_some())?;
        if self.source_id != DirectoryId::read(&from)? {
            return Err(Failure::input("from", "source identity changed"));
        }
        if let Some(a) = &self.archive {
            if &Archive::read(&self.source)? != a {
                return Err(Failure::input("from", "archive descriptor changed"));
            }
        }
        let mut args = self.point.pinned();
        args.push(self.attempt.clone());
        let bytes =
            self.destination
                .run(Some(&from), self.archive.as_ref(), "publish-bucket", &args)?;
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
