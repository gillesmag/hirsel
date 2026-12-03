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
) -> io::Result<Vec<SecretRight>> {
    let Mode::Serving(_, serve) = &launch.mode else {
        return Ok(Vec::new());
    };
    if serve.seat.is_none() && serve.archive.is_none() {
        return Ok(Vec::new());
    }
    if launch.recording.is_some() {
        return Err(io::Error::other("a Fleet seat cannot be recorded"));
    }
    let mut records = Vec::new();
    if let Some(seat) = &serve.seat {
        records = bucket_rights(seat, credentials, resolver, state)?;
    }
    if let Some(open) = &serve.archive {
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
    let mut records = vec![
        text(FLEET_SEAT, SEAT_ENDPOINT, "text", &seat.endpoint),
        text(FLEET_SEAT, SEAT_REGION, "text", &seat.region),
        text(FLEET_SEAT, SEAT_BUCKET, "text", &seat.bucket),
        text(FLEET_SEAT, SEAT_PREFIX, "text", &seat.prefix),
    ];
    records.extend(bucket_records(
        FLEET_SEAT,
        &credentials.name,
        crate::sealed_store::Vault::at(state).resolve(&credentials.name)?,
        &seat.endpoint,
        resolver,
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
