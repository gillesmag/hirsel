//! The host's bucket credential source and the private rights of one serving launch.
use super::session::{Launch, Seat};
use crate::sealed_store::{FLEET_WORKER, Vault};
use hirsel_core_net::{CredSource, secret_rights::*};
use hirsel_launch::resolver::Ceiling;
use std::{io, path::Path};

pub(super) enum Credentials {
    Sealed(String),
    Local {
        root: Seat,
        material: hirsel_core_net::host_envelope::PrivateBytes,
    },
}

const LOCAL_WORKER_CREDENTIAL: &str = "local_bucket_worker";

impl Credentials {
    pub(super) fn attach(
        state: &Path,
        envelope: &[u8],
        current: Option<&Self>,
    ) -> io::Result<Self> {
        if current.is_some_and(|seat| !matches!(seat, Self::Sealed(name) if name == FLEET_WORKER)) {
            return Err(io::Error::other("CredentialSourceConflict"));
        }
        Vault::at(state).attach_worker(envelope)?;
        Ok(Self::Sealed(FLEET_WORKER.into()))
    }

    pub(super) fn resolve(
        configured: Option<String>,
        installed: bool,
        state: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let vault = Vault::at(state);
        let pinned = installed || vault.worker_attached()?;
        let name = match configured {
            Some(source) => {
                let Ok(CredSource::Sealed(name)) = CredSource::parse(&source) else {
                    return Err("host.bucket.cred requires sealed:NAME".into());
                };
                if crate::sealed_store::is_store_backup_reserved(&name)
                    || name == crate::sealed_store::FLEET_CONTROL
                {
                    return Err("host.bucket.cred cannot use a host-reserved sealed secret".into());
                }
                if pinned && name != FLEET_WORKER {
                    return Err("CredentialSourceConflict".into());
                }
                name
            }
            None if pinned => FLEET_WORKER.into(),
            None => return Ok(None),
        };
        // Open the agreed envelope before admission. Serving resolves it again
        // so the next process uses the current generation after rotation.
        vault.resolve(&name)?;
        Ok(Some(Self::Sealed(name)))
    }

    pub(super) fn preview(&self) -> String {
        let name = match self {
            Self::Sealed(name) => name,
            Self::Local { .. } => LOCAL_WORKER_CREDENTIAL,
        };
        format!("Fleet seat Cred sealed:{name} kdf")
    }
}

fn text(set: u32, field: u32, policy: &str, value: &str) -> SecretRight {
    SecretRight {
        label: label(set, field),
        policy: policy.into(),
        material: value.as_bytes().to_vec().into(),
    }
}

pub(super) fn rights(
    launch: &Launch,
    credentials: Option<&Credentials>,
    resolver: &mut Ceiling,
    state: &std::path::Path,
    streamed: bool,
) -> io::Result<Vec<SecretRight>> {
    let Some(seat) = &launch.seat else {
        return Ok(Vec::new());
    };
    if launch.recording.is_some() {
        return Err(io::Error::other("a Fleet seat cannot be recorded"));
    }
    if streamed {
        // A streamed seat's set-3 right carries only its bucket coordinates; object
        // traffic travels over its journal slot's third descriptor (the object link),
        // so the child receives no bucket credential, Net or resolver.
        Ok(seat_coordinates([
            &seat.endpoint,
            &seat.region,
            &seat.bucket,
            &seat.prefix,
        ]))
    } else {
        bucket_rights(seat, credentials, resolver, state)
    }
}

pub(super) fn bucket_rights(
    seat: &super::session::Seat,
    credentials: Option<&Credentials>,
    resolver: &mut Ceiling,
    state: &Path,
) -> io::Result<Vec<SecretRight>> {
    let credentials = credentials.ok_or_else(|| io::Error::other("NoCredentials"))?;
    let (name, material) = match credentials {
        Credentials::Sealed(name) => (name.as_str(), Vault::at(state).resolve(name)?),
        Credentials::Local { root, material }
            if seat.endpoint == root.endpoint
                && seat.bucket == root.bucket
                && seat.region == root.region
                && seat.prefix.starts_with(&root.prefix) =>
        {
            (LOCAL_WORKER_CREDENTIAL, material.clone())
        }
        Credentials::Local { .. } => {
            return Err(io::Error::other("seat is outside the host's local_bucket"));
        }
    };
    seat_records(
        [&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix],
        name,
        material,
        resolver,
    )
}

/// The Fleet controller's bucket (docs/operator-settings.md `fleet.bucket.*`) as the same
/// bucket rights a seat holds: its coordinates, Net and credential. None without a bucket.
pub(super) fn controller_rights(
    state: &Path,
    resolver: &mut Ceiling,
) -> Result<Vec<SecretRight>, Box<dyn std::error::Error>> {
    let Some(bucket) = crate::operator_cli::fleet_bucket::controller_bucket(state)? else {
        return Ok(Vec::new());
    };
    let [endpoint, region, name, prefix] = &bucket.fields;
    Ok(seat_records(
        [endpoint, region, name, prefix],
        bucket.source,
        bucket.material,
        resolver,
    )?)
}

/// A seat's bucket coordinates in set 3: endpoint, region, bucket and optional non-empty
/// prefix. An empty prefix has no right, since a right holds at least one byte; the runtime
/// reads its absence as empty.
fn seat_coordinates([endpoint, region, bucket, prefix]: [&str; 4]) -> Vec<SecretRight> {
    let mut records = vec![
        text(FLEET_SEAT, SEAT_ENDPOINT, "text", endpoint),
        text(FLEET_SEAT, SEAT_REGION, "text", region),
        text(FLEET_SEAT, SEAT_BUCKET, "text", bucket),
    ];
    if !prefix.is_empty() {
        records.push(text(FLEET_SEAT, SEAT_PREFIX, "text", prefix));
    }
    records
}

/// A bucket's rights in the seat's set: its endpoint, region, bucket and prefix as text,
/// then its Net and credential.
pub(super) fn seat_records(
    coords: [&str; 4],
    name: &str,
    material: hirsel_core_net::host_envelope::PrivateBytes,
    resolver: &mut Ceiling,
) -> io::Result<Vec<SecretRight>> {
    let mut records = seat_coordinates(coords);
    records.extend(bucket_records(
        FLEET_SEAT, name, material, coords[0], resolver,
    )?);
    Ok(records)
}

pub(super) fn bucket_records(
    set: u32,
    name: &str,
    material: hirsel_core_net::host_envelope::PrivateBytes,
    endpoint: &str,
    resolver: &mut Ceiling,
) -> io::Result<Vec<SecretRight>> {
    let (rules, secure, host) = super::telemetry::endpoint_grant("Fleet bucket endpoint", endpoint)
        .map_err(io::Error::other)?;
    if !secure
        && !host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return Err(io::Error::other(
            "a Fleet bucket requires HTTPS or the loopback object simulator",
        ));
    }
    let rules = if host.parse::<std::net::IpAddr>().is_ok() {
        // std.object resolves literal endpoints through Net as well.
        format!("Resolve {host};{rules}")
    } else {
        resolver.resolve(host);
        rules
    };
    Ok(vec![
        text(set, SEAT_NET, "net", &rules),
        text(set, SEAT_CRED, "kdf", &format!("sealed:{name}")),
        SecretRight {
            label: label(set, SEAT_CRED_MATERIAL),
            policy: "kdf".into(),
            material,
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Fleet bucket with the default empty prefix (or attached as `s3://BUCKET`) still
    /// encodes into the seat's rights descriptor, which refuses zero-length material; the
    /// prefix right is absent, and any other prefix is carried byte for byte.
    #[test]
    fn empty_prefix_bucket_rights_encode() {
        for prefix in ["", "fleet/"] {
            let records = seat_records(
                ["http://127.0.0.1:9000", "us-east-1", "drill", prefix],
                "fleet_bucket_key",
                br#"{"Version":1,"AccessKeyId":"A","SecretAccessKey":"K"}"#
                    .to_vec()
                    .into(),
                &mut Ceiling::default(),
            )
            .unwrap();
            let decoded = decode(&encode(&records).unwrap()).unwrap();
            let carried: Vec<_> = decoded
                .iter()
                .filter(|right| right.label == label(FLEET_SEAT, SEAT_PREFIX))
                .map(|right| right.material.to_vec())
                .collect();
            let wanted: Vec<Vec<u8>> = if prefix.is_empty() {
                Vec::new()
            } else {
                vec![prefix.as_bytes().to_vec()]
            };
            assert_eq!(carried, wanted, "prefix {prefix:?}");
        }
    }
}

/// The window over which the launcher aggregates its bucket failures (SPEC 9424 §11.9).
pub(super) const BUCKET_LOG: std::time::Duration = std::time::Duration::from_secs(10);

/// One component's bucket failures since its last line: counts by error class and at most
/// three example Place numbers. A window opens at the first flush that finds a failure and
/// closes [`BUCKET_LOG`] later with one line; the first whole quiet window after a line
/// logs one recovery line.
pub(super) struct BucketLog {
    who: &'static str,
    since: Option<std::time::Instant>,
    quiet: Option<std::time::Instant>,
    classes: std::collections::BTreeMap<String, u64>,
    examples: Vec<u64>,
    failing: bool,
}

impl BucketLog {
    pub(super) fn new(who: &'static str) -> Self {
        Self {
            who,
            since: None,
            quiet: None,
            classes: std::collections::BTreeMap::new(),
            examples: Vec::new(),
            failing: false,
        }
    }

    /// Count one failure of `class`, for `place` when one is involved.
    pub(super) fn failed(&mut self, class: &str, place: Option<u64>) {
        *self.classes.entry(class.to_owned()).or_default() += 1;
        if let Some(place) = place
            && self.examples.len() < 3
            && !self.examples.contains(&place)
        {
            self.examples.push(place);
        }
    }

    /// The line due at `now`, if any.
    pub(super) fn line(&mut self, now: std::time::Instant) -> Option<String> {
        if self.classes.is_empty() {
            if !self.failing {
                return None;
            }
            let quiet = *self.quiet.get_or_insert(now);
            if now.duration_since(quiet) < BUCKET_LOG {
                return None;
            }
            (self.failing, self.quiet) = (false, None);
            return Some(format!("{}: bucket recovered", self.who));
        }
        self.quiet = None;
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) < BUCKET_LOG {
            return None;
        }
        let mut line = format!("{}: bucket failures in the last 10 s:", self.who);
        for (class, n) in std::mem::take(&mut self.classes) {
            line.push_str(&format!(" {class} {n}"));
        }
        if !self.examples.is_empty() {
            line.push_str("; Places");
            for place in std::mem::take(&mut self.examples) {
                line.push_str(&format!(" {place}"));
            }
        }
        (self.since, self.failing) = (None, true);
        Some(line)
    }

    /// Print the line due now, if any.
    pub(super) fn flush(&mut self) {
        if let Some(line) = self.line(std::time::Instant::now()) {
            eprintln!("{line}");
        }
    }
}
