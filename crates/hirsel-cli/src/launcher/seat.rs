//! The host's bucket credential source and the private rights of one serving launch.
use super::session::{Launch, Mode};
use crate::launch_settings::{self as settings, Assignments};
use hirsel_config_schema::host_v1::BucketCredentials;
use hirsel_core_net::{CredSource, SecretSource, secret_rights::*};
use hirsel_launch::resolver::Ceiling;
use std::{io, process::Command};

pub(super) enum Credentials {
    Key { access: String, source: String },
    Cred(String),
}

impl Credentials {
    pub(super) fn resolve(
        settings: &mut Assignments,
        file: Option<BucketCredentials>,
    ) -> Result<Option<Self>, String> {
        let (access, key, cred) = file.map_or((None, None, None), |f| (f.access, f.key, f.cred));
        let access = settings::merge(
            settings::BUCKET_ACCESS,
            settings.take(settings::BUCKET_ACCESS),
            access,
        )?;
        let key = settings::merge(
            settings::BUCKET_KEY,
            settings.take(settings::BUCKET_KEY),
            key,
        )?;
        let cred = settings::merge(
            settings::BUCKET_CRED,
            settings.take(settings::BUCKET_CRED),
            cred,
        )?;
        match (access, key, cred) {
            (None, None, None) => Ok(None),
            (Some(access), Some(source), None)
                if !access.is_empty() && SecretSource::parse(&source).is_some() =>
            {
                Ok(Some(Self::Key { access, source }))
            }
            (None, None, Some(source)) => {
                CredSource::parse(&source).map_err(|why| format!("host.bucket.cred: {why}"))?;
                Ok(Some(Self::Cred(source)))
            }
            _ => Err(
                "host.bucket requires either a valid access and key pair or a Cred source".into(),
            ),
        }
    }

    pub(super) fn preview(&self) -> String {
        match self {
            Self::Key { source, .. } => format!("Fleet seat Secret {source} kdf"),
            Self::Cred(source) => format!("Fleet seat Cred {source} kdf"),
        }
    }

    pub(super) fn remove_environment(&self, command: &mut Command) {
        if let Self::Key { source, .. } = self
            && let Some(SecretSource::Env(name)) = SecretSource::parse(source)
        {
            command.env_remove(name);
        }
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
    let mut rights = vec![
        text(SEAT_ENDPOINT, "text", &seat.endpoint),
        text(SEAT_REGION, "text", &seat.region),
        text(SEAT_BUCKET, "text", &seat.bucket),
        text(SEAT_PREFIX, "text", &seat.prefix),
        text(SEAT_NET, "net", &rules),
    ];
    match credentials {
        Credentials::Key { access, source } => {
            if let Some(SecretSource::File(path) | SecretSource::Dotenv { path, .. }) =
                SecretSource::parse(source)
            {
                let path = std::path::absolute(path)?;
                let path = path.to_str().ok_or_else(|| {
                    io::Error::other("host.bucket.key source is outside a UTF-8 working directory")
                })?;
                rights.push(text(SEAT_KEY_FILE, "text", path));
            }
            rights.push(text(SEAT_ACCESS, "text", access));
            rights.push(SecretRight {
                label: label(FLEET_SEAT, SEAT_KEY),
                policy: "kdf".into(),
                material: match SecretSource::parse(source) {
                    Some(SecretSource::Sealed(name)) => {
                        crate::sealed_store::Vault::at(state).resolve(name)?
                    }
                    _ => {
                        hirsel_rt_host::secret::source_material(source).map_err(io::Error::other)?
                    }
                },
            });
        }
        Credentials::Cred(source) => {
            if let Ok(CredSource::Sealed(name)) = CredSource::parse(source) {
                rights.push(SecretRight {
                    label: label(FLEET_SEAT, SEAT_CRED_MATERIAL),
                    policy: "kdf".into(),
                    material: crate::sealed_store::Vault::at(state).resolve(&name)?,
                });
            }
            resolver.credential(source);
            rights.push(text(SEAT_CRED, "kdf", source));
        }
    }
    Ok(rights)
}
