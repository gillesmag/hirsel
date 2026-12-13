use super::session::{Launch, Seat};
use crate::sealed_store::{FLEET_WORKER, Vault};
use hirsel_core_net::{CredSource, secret_rights::*};
use hirsel_launch::resolver::Ceiling;
use std::{io, path::Path};

pub(super) enum Credentials {
    Sealed(String),
    Local {
        broker: Option<super::local_opener::Broker>,
        root: Seat,
        material: hirsel_core_net::host_envelope::PrivateBytes,
    },
}

const LOCAL_WORKER_CREDENTIAL: &str = "local_bucket_worker";

impl Credentials {
    pub(super) fn resolve(
        configured: Option<String>,
        installed: bool,
        state: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let vault = Vault::at(state);
        let pinned = installed;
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
    opener: &mut Option<super::local_opener::Lease>,
) -> io::Result<Vec<SecretRight>> {
    let Some((seat, tenant)) = &launch.seat else {
        return Ok(Vec::new());
    };
    if launch.recording.is_some() {
        return Err(io::Error::other("a Fleet seat cannot be recorded"));
    }
    let mut checkpoint = if streamed {
        Vec::new()
    } else {
        checkpoint_rights(state, Some(tenant))?
    };
    let mut rights = if streamed {
        streamed_rights(seat)
    } else if let Some(Credentials::Local { root, broker, .. }) = credentials {
        let broker = broker
            .as_ref()
            .ok_or_else(|| io::Error::other("local Store opener broker unavailable"))?;
        let (place, _) = launch
            .place
            .ok_or_else(|| io::Error::other("standalone local seat requires a Place"))?;
        let (material, lease) = broker.opener(root, seat, place)?;
        let mut rights = seat_records(
            [&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix],
            "local_store_opener",
            material,
            resolver,
        )?;
        rights.push(text(FLEET_SEAT, SEAT_PROTECTED_OPENER, "text", "1"));
        *opener = Some(lease);
        rights
    } else {
        bucket_rights(seat, credentials, resolver, state)?
    };
    rights.append(&mut checkpoint);
    Ok(rights)
}

pub(super) fn checkpoint_rights(
    state: &Path,
    tenant: Option<&str>,
) -> io::Result<Vec<SecretRight>> {
    use crate::operator_cli::{
        store_custody::read_custody_record,
        store_process::{BackupRight, is_recording_or_replaying, resolve_backup_right},
    };
    if is_recording_or_replaying() {
        return Ok(Vec::new());
    }
    let custody = match read_custody_record(state) {
        Ok(record) => record,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    if tenant.is_some_and(|tenant| custody.tenant != tenant) {
        return Ok(Vec::new());
    }
    let mut key = resolve_backup_right(&Vault::at(state), BackupRight::Seal)?;
    key.label = label(FLEET_SEAT, SEAT_CHECKPOINT_KEY);
    Ok(vec![
        key,
        text(
            FLEET_SEAT,
            SEAT_CHECKPOINT_DEPLOYMENT,
            "text",
            &custody.deployment,
        ),
        text(FLEET_SEAT, SEAT_CHECKPOINT_TENANT, "text", &custody.tenant),
        text(FLEET_SEAT, SEAT_CHECKPOINT_SIGNER, "text", &custody.signer),
    ])
}

pub(super) fn streamed_rights(seat: &Seat) -> Vec<SecretRight> {
    seat_coordinates([&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix])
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
        Credentials::Local { root, material, .. }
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

pub(super) fn fork_coordinates(home: &Seat, prefix: &str) -> Vec<SecretRight> {
    seat_coordinates([&home.endpoint, &home.region, &home.bucket, prefix])
}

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

pub(super) const BUCKET_LOG: std::time::Duration = std::time::Duration::from_secs(10);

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

    pub(super) fn failed(&mut self, class: &str, place: Option<u64>) {
        *self.classes.entry(class.to_owned()).or_default() += 1;
        if let Some(place) = place
            && self.examples.len() < 3
            && !self.examples.contains(&place)
        {
            self.examples.push(place);
        }
    }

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

    pub(super) fn flush(&mut self) {
        if let Some(line) = self.line(std::time::Instant::now()) {
            eprintln!("{line}");
        }
    }
}
