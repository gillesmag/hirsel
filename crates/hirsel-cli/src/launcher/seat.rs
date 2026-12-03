//! The host's bucket credential source and the private rights of one serving launch.
use super::session::{Launch, Mode};
use crate::launch_settings::{self as settings, Assignments};
use hirsel_config_schema::host_v1::BucketCredentials;
use hirsel_core_net::{CredSource, secret_rights::*};
use hirsel_launch::resolver::Ceiling;
use std::{io, path::Path};

pub(super) struct Credentials {
    name: String,
}

impl Credentials {
    pub(super) fn attach(state: &Path, envelope: &[u8]) -> io::Result<Self> {
        let vault = crate::sealed_store::Vault::at(state);
        vault.attach_worker(envelope)?;
        Ok(Self {
            name: crate::sealed_store::FLEET_WORKER.into(),
        })
    }

    pub(super) fn resolve(
        settings: &mut Assignments,
        file: Option<BucketCredentials>,
        state: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some(source) = settings::merge(
            settings::BUCKET_CRED,
            settings.take(settings::BUCKET_CRED),
            file.map(|bucket| bucket.cred),
        )?
        else {
            return Ok(crate::sealed_store::Vault::at(state)
                .worker_attached()?
                .then(|| Self {
                    name: crate::sealed_store::FLEET_WORKER.into(),
                }));
        };
        let Ok(CredSource::Sealed(name)) = CredSource::parse(&source) else {
            return Err("host.bucket.cred requires sealed:NAME".into());
        };
        // Admit the seat only if this host can open the envelope. Each launch
        // resolves it again so a rotated credential reaches the next process.
        crate::sealed_store::Vault::at(state).resolve(&name)?;
        Ok(Some(Self { name }))
    }

    pub(super) fn preview(&self) -> String {
        format!("Fleet seat Cred sealed:{} kdf", self.name)
    }
}

fn text(field: u32, policy: &str, value: &str) -> SecretRight {
    SecretRight {
        label: label(FLEET_SEAT, field),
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
    let Some(seat) = &serve.seat else {
        return Ok(Vec::new());
    };
    if launch.recording.is_some() {
        return Err(io::Error::other("a Fleet seat cannot be recorded"));
    }
    bucket_rights(seat, credentials, resolver, state)
}

pub(super) fn bucket_rights(
    seat: &super::session::Seat,
    credentials: Option<&Credentials>,
    resolver: &mut Ceiling,
    state: &Path,
) -> io::Result<Vec<SecretRight>> {
    let credentials = credentials.ok_or_else(|| io::Error::other("NoCredentials"))?;
    let (rules, secure, host) =
        super::telemetry::endpoint_grant("Fleet seat endpoint", &seat.endpoint)
            .map_err(io::Error::other)?;
    if !secure
        && !host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return Err(io::Error::other(
            "a Fleet seat requires HTTPS or the loopback object simulator",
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
        text(SEAT_ENDPOINT, "text", &seat.endpoint),
        text(SEAT_REGION, "text", &seat.region),
        text(SEAT_BUCKET, "text", &seat.bucket),
        text(SEAT_PREFIX, "text", &seat.prefix),
        text(SEAT_NET, "net", &rules),
        text(SEAT_CRED, "kdf", &format!("sealed:{}", credentials.name)),
        SecretRight {
            label: label(FLEET_SEAT, SEAT_CRED_MATERIAL),
            policy: "kdf".into(),
            material: crate::sealed_store::Vault::at(state).resolve(&credentials.name)?,
        },
    ])
}
