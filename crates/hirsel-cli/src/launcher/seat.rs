//! The host's bucket credential source and the private rights of one serving launch.
use super::session::{Launch, Mode, Wire};
use crate::sealed_store::{FLEET_WORKER, Vault};
use hirsel_core_net::{CredSource, secret_rights::*};
use hirsel_launch::resolver::Ceiling;
use std::{io, path::Path};

pub(super) struct Credentials {
    name: String,
}

impl Credentials {
    pub(super) fn attach(
        state: &Path,
        envelope: &[u8],
        current: Option<&Self>,
    ) -> io::Result<Self> {
        if current.is_some_and(|seat| seat.name != FLEET_WORKER) {
            return Err(io::Error::other("CredentialSourceConflict"));
        }
        Vault::at(state).attach_worker(envelope)?;
        Ok(Self {
            name: FLEET_WORKER.into(),
        })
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
        Ok(Some(Self { name }))
    }

    pub(super) fn preview(&self) -> String {
        format!("Fleet seat Cred sealed:{} kdf", self.name)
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
    let archive = match &launch.mode {
        Mode::Serving(_, serve) => serve.archive.as_ref(),
        _ => None,
    };
    if launch.seat.is_none() && archive.is_none() {
        return Ok(Vec::new());
    }
    if launch.recording.is_some() {
        return Err(io::Error::other("a Fleet seat cannot be recorded"));
    }
    let mut records = Vec::new();
    if let Some(seat) = &launch.seat {
        records = if streamed {
            // A streamed seat's set-3 right carries only its bucket coordinates; object
            // traffic travels over its journal slot's third descriptor (the object link),
            // so the child receives no bucket credential, Net or resolver.
            seat_coordinates([&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix])
        } else {
            bucket_rights(seat, credentials, resolver, state)?
        };
    }
    if let Some(open) = archive {
        records.push(SecretRight {
            label: label(FLEET_ARCHIVE_OPEN, 0),
            policy: "codec".into(),
            material: open.encode().into(),
        });
        let sink = &open.binding.sink;
        let vault = crate::sealed_store::Vault::at(state);
        let read = vault.archive_grant(ArchiveRole::Read, &open.read)?;
        let write = vault.archive_grant(ArchiveRole::Write, &open.write)?;
        let read_id = crate::operator_cli::bucket_access_key(&read)?;
        let write_id = crate::operator_cli::bucket_access_key(&write)?;
        if read_id == write_id {
            return Err(io::Error::other(
                "Fleet archive read and write require distinct principals",
            ));
        }
        if let Some(credentials) = credentials {
            let local;
            let seat = match records
                .iter()
                .find(|r| r.label == label(FLEET_SEAT, SEAT_CRED_MATERIAL))
            {
                Some(sealed) => &sealed.material,
                None => {
                    local = vault.resolve(&credentials.name)?;
                    &local
                }
            };
            let seat_id = crate::operator_cli::bucket_access_key(seat)?;
            if seat_id == read_id || seat_id == write_id {
                return Err(io::Error::other(
                    "Fleet archive roles require a separate seat principal",
                ));
            }
        }
        for (role, material) in [(ArchiveRole::Read, read), (ArchiveRole::Write, write)] {
            records.extend(bucket_records(
                role.set(),
                role.name(),
                material,
                &sink.endpoint,
                resolver,
            )?);
        }
    }
    Ok(records)
}

pub(super) fn bucket_rights(
    seat: &super::session::Seat,
    credentials: Option<&Credentials>,
    resolver: &mut Ceiling,
    state: &Path,
) -> io::Result<Vec<SecretRight>> {
    let credentials = credentials.ok_or_else(|| io::Error::other("NoCredentials"))?;
    seat_records(
        [&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix],
        &credentials.name,
        crate::sealed_store::Vault::at(state).resolve(&credentials.name)?,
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
fn seat_records(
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
