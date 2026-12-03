//! Bind typed CLI assignments at the same boundaries as manifest settings.
use std::time::{Duration, Instant};

pub(crate) use hirsel_config_schema::launch::*;

pub(crate) fn duration(field: Number, value: u64) -> Result<Duration, String> {
    let value = Duration::from_millis(field.check(value)?);
    Instant::now()
        .checked_add(value)
        .map(|_| value)
        .ok_or_else(|| format!("{}: deadline does not fit this host's clock", field.key))
}

/// Fill omitted source settings using the group's approved recipe.
pub(crate) fn forward_approved(
    package: &std::path::Path,
    approved: &hirsel_core_ir::release_recipe::Launch,
    args: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let declared = hirsel_pkg::package_workspace::launch_settings(package)?;
    for (key, explicit, current) in [
        (BUILD_ROOT.key, declared.root_limit, approved.root_limit),
        (PLACE_BYTES.key, declared.n_place, approved.n_place),
    ] {
        match explicit {
            None => args.extend(["--set".into(), format!("{key}={current}")]),
            Some(value) if value == current => {}
            Some(value) => {
                return Err(format!(
                    "{key}: {value} differs from the approved allowance {current}"
                )
                .into());
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostPolicy {
    pub admission_ms: u64,
    pub cutover_pause_ms: u64,
    pub evolve_pause_rows: u64,
    pub evolve_rounds: u64,
    pub source_bytes: u64,
    pub manifest_bytes: u64,
    pub diagnostics_bytes: u64,
    pub reply_bytes: u64,
    pub workload_page: u64,
    pub event_retention: u64,
    pub event_page: u64,
    pub backoff_first: u64,
    pub max: u64,
    pub healthy_reset: u64,
    pub interval: u64,
    pub publication_grace: u64,
    pub place_key_bytes: u64,
    pub place_seed_bytes: u64,
    /// How many edge KEK generations `host.edge.kek` lists.
    pub edge_keks: u64,
    pub place_publish_cpu_seconds: u64,
    pub place_publish_memory_bytes: u64,
    pub place_publish_wall_ms: u64,
    pub place_publish_slots: u64,
    pub place_image_bytes: u64,
}

/// `host.edge` as the launcher holds it: the sources it reads at every start of the
/// `certs@1` host (launch.md "Secret rights").
pub(crate) type Edge = hirsel_config_schema::host_v1::EdgeSettings;
pub(crate) type CertSettings = hirsel_config_schema::host_v1::CertSettings;

pub(crate) fn edge_kek_rights(
    generations: &[u32],
    state: &std::path::Path,
) -> std::io::Result<Vec<hirsel_core_net::secret_rights::SecretRight>> {
    use hirsel_core_net::secret_rights::{EDGE_KEK, SecretRight, label};
    let vault = crate::sealed_store::Vault::at(state);
    generations
        .iter()
        .map(|&generation| {
            Ok(SecretRight {
                label: label(EDGE_KEK, generation),
                policy: "wrap".into(),
                material: vault.resolve(&format!("edge.{generation}"))?,
            })
        })
        .collect()
}

/// The secret rights and the provider words of one `certs@1` start. An unreadable KEK
/// source refuses the start; an unreadable DNS credential leaves that entry ungranted.
pub(crate) fn edge_start(
    edge: &Edge,
    certs: Option<&CertSettings>,
    state: &std::path::Path,
) -> std::io::Result<(
    Vec<hirsel_core_net::secret_rights::SecretRight>,
    Vec<String>,
)> {
    let mut rights = edge_kek_rights(&edge.kek, state)?;
    let mut grants = Vec::new();
    for (number, entry) in certs
        .and_then(|certs| certs.dns.as_deref())
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let number = u32::try_from(number).map_err(std::io::Error::other)?;
        if let Ok(right) = dns_right(state, &entry.provider, number, None) {
            grants.push((right.label, entry));
            rights.push(right);
        }
    }
    let mut encoded = hirsel_client::codec::Writer::new(false);
    codec_count(&mut encoded, grants.len())?;
    for (label, entry) in grants {
        encode_dns_grant(&mut encoded, label, &entry.name, &entry.provider)?;
    }
    let mut words = vec![format!(
        "--certs-dns-grants={}",
        hirsel_core_ids::hex::encode(&encoded.finish()),
    )];
    if let Some(certs) = certs {
        if let Some(directory) = &certs.directory {
            words.push(format!("--certs-directory={directory}"));
        }
        if let Some(contact) = &certs.contact {
            words.push(format!("--certs-contact={contact}"));
        }
        if certs.terms_agreed == Some(true) {
            words.push("--certs-terms-agreed".into());
        }
    }
    Ok((rights, words))
}

pub(crate) fn resolve_dns_credential(
    state: Option<&std::path::Path>,
    provider: &hirsel_config_schema::host_v1::DnsProviderSpec,
    relative_to: Option<&std::path::Path>,
) -> std::io::Result<hirsel_core_net::host_envelope::PrivateBytes> {
    use hirsel_config_schema::host_v1::{Binding, DnsProviderSpec};
    let source = match provider {
        DnsProviderSpec::Cloudflare { token, .. } => token,
        DnsProviderSpec::Route53 { secret_key, .. } => secret_key,
    };
    let mut material: hirsel_core_net::host_envelope::PrivateBytes = match source {
        Binding::Environment(name) => std::env::var_os(name)
            .map(|v| v.into_encoded_bytes().into())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("DNS credential environment variable {name} is not set"),
                )
            }),
        Binding::File(path) => {
            let path = std::path::Path::new(path);
            let path = relative_to.map_or_else(|| path.to_owned(), |base| base.join(path));
            std::fs::read(&path)
                .map(Into::into)
                .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
        }
        Binding::Sealed(name) if hirsel_core_net::SecretSource::valid_sealed_name(name) => {
            let state = state.ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "sealed DNS credential {name:?} requires --state DIR or a local --context"
                    ),
                )
            })?;
            crate::sealed_store::Vault::at(state).resolve(name)
        }
        Binding::Sealed(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid sealed DNS credential name",
        )),
    }?;
    while matches!(material.last(), Some(b'\r' | b'\n')) {
        material.pop();
    }
    if material.is_empty() {
        return Err(std::io::Error::other("empty DNS credential"));
    }
    Ok(material)
}

fn dns_right(
    state: &std::path::Path,
    provider: &hirsel_config_schema::host_v1::DnsProviderSpec,
    number: u32,
    relative_to: Option<&std::path::Path>,
) -> std::io::Result<hirsel_core_net::secret_rights::SecretRight> {
    use hirsel_config_schema::host_v1::DnsProviderSpec;
    use hirsel_core_net::secret_rights::{EDGE_DNS, SecretRight, label};
    let policy = match provider {
        DnsProviderSpec::Cloudflare { .. } => "tls_send(api.cloudflare.com)",
        DnsProviderSpec::Route53 { .. } => "kdf",
    };
    let material = resolve_dns_credential(Some(state), provider, relative_to)?;
    Ok(SecretRight {
        label: label(EDGE_DNS, number),
        policy: policy.into(),
        material,
    })
}

fn codec_count(out: &mut hirsel_client::codec::Writer, count: usize) -> std::io::Result<()> {
    out.count(count).map_err(std::io::Error::other)
}

fn codec_text(out: &mut hirsel_client::codec::Writer, value: &str) -> std::io::Result<()> {
    <u8 as hirsel_client::codec::Wire>::write_list(value.as_bytes(), out)
        .map_err(std::io::Error::other)
}

fn encode_dns_grant(
    out: &mut hirsel_client::codec::Writer,
    label: u64,
    name: &str,
    provider: &hirsel_config_schema::host_v1::DnsProviderSpec,
) -> std::io::Result<()> {
    use hirsel_config_schema::host_v1::DnsProviderSpec;
    hirsel_client::codec::Wire::write(&label, out).map_err(std::io::Error::other)?;
    codec_text(out, name)?;
    match provider {
        DnsProviderSpec::Cloudflare { zone_id, .. } => {
            out.tag(0);
            codec_text(out, zone_id)
        }
        DnsProviderSpec::Route53 {
            hosted_zone,
            access_key_id,
            ..
        } => {
            out.tag(1);
            codec_text(out, hosted_zone)?;
            codec_text(out, access_key_id)
        }
    }
}

/// Bind the optional steering file before starting the controller. Only the public
/// configuration is appended to its arguments.
pub(crate) fn fleet_dns(
    state: &std::path::Path,
    command: &mut std::process::Command,
) -> Result<Option<hirsel_core_net::secret_rights::SecretRight>, Box<dyn std::error::Error>> {
    use hirsel_config_schema::{Config, host_v1::FleetDnsSteering};
    use hirsel_core_net::secret_rights;
    use std::fs::File;

    command.env_remove(secret_rights::SECRET_RIGHTS_ENV);
    let directory = state.join("identity");
    let path = directory.join("dns.hcfg");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display()).into()),
    };
    let bytes = hirsel_config_schema::read_bounded(file)?;
    let config = FleetDnsSteering::read(&bytes, Default::default())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    check_provider(&config.provider).map_err(|why| format!("{}: {why}", path.display()))?;
    let right = dns_right(state, &config.provider, 0, Some(&directory))
        .map_err(|e| format!("{} DNS credential: {e}", path.display()))?;
    let mut encoded = hirsel_client::codec::Writer::new(false);
    codec_text(&mut encoded, &config.address_zone)?;
    encode_dns_grant(
        &mut encoded,
        right.label,
        &config.record_name,
        &config.provider,
    )?;
    codec_count(&mut encoded, config.edges.len())?;
    for edge in config.edges {
        hirsel_client::codec::Wire::write(&edge.node, &mut encoded)?;
        codec_count(&mut encoded, edge.addresses.len())?;
        for address in edge.addresses {
            codec_text(&mut encoded, &address)?;
        }
    }
    command.arg(hirsel_core_ids::hex::encode(&encoded.finish()));
    Ok(Some(right))
}

fn check_provider(provider: &hirsel_config_schema::host_v1::DnsProviderSpec) -> Result<(), String> {
    use hirsel_config_schema::host_v1::DnsProviderSpec;
    let valid = match provider {
        DnsProviderSpec::Cloudflare { zone_id, .. } => !zone_id.is_empty(),
        DnsProviderSpec::Route53 {
            hosted_zone,
            access_key_id,
            ..
        } => !hosted_zone.is_empty() && !access_key_id.is_empty(),
    };
    if valid {
        Ok(())
    } else {
        Err("incomplete DNS provider coordinates".into())
    }
}

fn check_edge(edge: &Edge) -> Result<(), String> {
    let mut generations = std::collections::BTreeSet::new();
    if !edge.kek.iter().all(|kek| generations.insert(*kek)) {
        return Err("host.edge.kek: a generation is listed twice".into());
    }
    Ok(())
}

pub(crate) fn check_certs(certs: &CertSettings) -> Result<(), String> {
    if certs.directory.as_deref().is_some_and(|url| {
        url.strip_prefix("https://")
            .is_none_or(|rest| rest.split('/').next().is_none_or(str::is_empty))
            || url.chars().any(|c| c.is_control() || c.is_whitespace())
    }) {
        return Err("host.certs.directory requires an HTTPS directory URL".into());
    }
    if certs.contact.as_deref().is_some_and(str::is_empty) {
        return Err("host.certs.contact requires a contact URI".into());
    }
    let mut names = std::collections::BTreeSet::new();
    for entry in certs.dns.as_deref().unwrap_or_default() {
        let name = &entry.name;
        if name.is_empty() || !names.insert(name) {
            return Err(format!(
                "host.certs.dns: entry name {name:?} is empty or repeated"
            ));
        }
        check_provider(&entry.provider).map_err(|why| format!("host.certs.dns: {name}: {why}"))?;
    }
    Ok(())
}
impl HostPolicy {
    pub fn resolve(
        cli: &mut Assignments,
        file: Option<&hirsel_config_schema::host_v1::Host>,
    ) -> Result<Self, String> {
        let mut number = |field: Number, from_file: Option<u64>| -> Result<u64, String> {
            let value = merge(field.key, cli.number(field)?, from_file)?
                .or(field.default)
                .unwrap();
            field.check(value)
        };
        let operator = file.and_then(|f| f.operator.as_ref());
        let evolve = file.and_then(|f| f.evolve.as_ref());
        let restart = file.and_then(|f| f.restart.as_ref());
        let gc = file.and_then(|f| f.gc.as_ref());
        let places = file.and_then(|f| f.places.as_ref());
        let edge = file.and_then(|f| f.edge.as_ref());
        if let Some(edge) = edge {
            check_edge(edge)?;
        }
        if let Some(certs) = file.and_then(|f| f.certs.as_ref()) {
            check_certs(certs)?;
        }
        let publish = places.and_then(|p| p.publish.as_ref());
        let policy = Self {
            admission_ms: number(ADMISSION_MS, operator.and_then(|s| s.admission_ms))?,
            cutover_pause_ms: number(CUTOVER_PAUSE_MS, operator.and_then(|s| s.cutover_pause_ms))?,
            evolve_pause_rows: number(EVOLVE_PAUSE_ROWS, evolve.and_then(|s| s.pause_rows))?,
            evolve_rounds: number(EVOLVE_ROUNDS, evolve.and_then(|s| s.rounds))?,
            source_bytes: number(SOURCE_BYTES, operator.and_then(|s| s.source_bytes))?,
            manifest_bytes: number(MANIFEST_BYTES, operator.and_then(|s| s.manifest_bytes))?,
            diagnostics_bytes: number(
                DIAGNOSTICS_BYTES,
                operator.and_then(|s| s.diagnostics_bytes),
            )?,
            reply_bytes: number(REPLY_BYTES, operator.and_then(|s| s.reply_bytes))?,
            workload_page: number(WORKLOAD_PAGE, operator.and_then(|s| s.workload_page))?,
            event_retention: number(EVENT_RETENTION, operator.and_then(|s| s.event_retention))?,
            event_page: number(EVENT_PAGE, operator.and_then(|s| s.event_page))?,
            backoff_first: number(BACKOFF_FIRST, restart.and_then(|s| s.backoff_first))?,
            max: number(MAX, restart.and_then(|s| s.max))?,
            healthy_reset: number(HEALTHY_RESET, restart.and_then(|s| s.healthy_reset))?,
            interval: number(INTERVAL, gc.and_then(|s| s.interval))?,
            publication_grace: number(PUBLICATION_GRACE, gc.and_then(|s| s.publication_grace))?,
            place_key_bytes: number(PLACE_KEY_BYTES, places.and_then(|s| s.key_bytes))?,
            place_seed_bytes: number(PLACE_SEED_BYTES, places.and_then(|s| s.seed_bytes))?,
            edge_keks: edge.map_or(0, |edge| edge.kek.len() as u64),
            place_publish_cpu_seconds: number(
                PLACE_PUBLISH_CPU,
                publish.and_then(|s| s.cpu_seconds),
            )?,
            place_publish_memory_bytes: number(
                PLACE_PUBLISH_MEMORY,
                publish.and_then(|s| s.memory_bytes),
            )?,
            place_publish_wall_ms: number(PLACE_PUBLISH_WALL, publish.and_then(|s| s.wall_ms))?,
            place_publish_slots: number(PLACE_PUBLISH_SLOTS, publish.and_then(|s| s.slots))?,
            place_image_bytes: number(PLACE_IMAGE_BYTES, places.and_then(|s| s.image_bytes))?,
        };
        if policy.backoff_first > policy.max {
            return Err("host.restart.backoff_first exceeds host.restart.max".into());
        }
        if policy.source_bytes + policy.manifest_bytes
            > crate::launcher::admit::protocol::MAX_FRAME as u64
        {
            return Err("host.operator.source_bytes plus host.operator.manifest_bytes exceeds launcher frame".into());
        }
        Ok(policy)
    }

    pub fn bootstrap_arguments(self) -> [u64; 20] {
        [
            self.admission_ms,
            self.cutover_pause_ms,
            self.source_bytes,
            self.manifest_bytes,
            self.diagnostics_bytes,
            self.reply_bytes,
            self.backoff_first,
            self.max,
            self.healthy_reset,
            self.interval,
            self.publication_grace,
            self.workload_page,
            self.event_retention,
            self.event_page,
            self.place_key_bytes,
            self.place_seed_bytes,
            self.edge_keks,
            self.place_publish_cpu_seconds,
            self.place_publish_memory_bytes,
            self.place_publish_wall_ms,
        ]
    }
}
#[cfg(test)]
impl Default for HostPolicy {
    fn default() -> Self {
        Self::resolve(&mut Assignments::default(), None).unwrap()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DevTiming {
    pub rescan: Duration,
    pub poll: Duration,
    pub stop_grace: Duration,
    pub ready: Duration,
    pub desk_timeline_bytes: u64,
}

impl DevTiming {
    pub(crate) fn resolve(
        assignments: &mut Assignments,
        file: Option<&hirsel_config_schema::host_v1::DevSettings>,
    ) -> Result<Self, String> {
        let timeline = merge(
            DEV_DESK_TIMELINE_BYTES.key,
            assignments.number(DEV_DESK_TIMELINE_BYTES)?,
            file.and_then(|dev| dev.desk.as_ref())
                .and_then(|desk| desk.timeline_bytes),
        )?;
        let desk_timeline_bytes =
            DEV_DESK_TIMELINE_BYTES.check(timeline.or(DEV_DESK_TIMELINE_BYTES.default).unwrap())?;
        let mut time = |field: Number, value| {
            let explicit = merge(field.key, assignments.number(field)?, value)?;
            duration(field, explicit.or(field.default).unwrap())
        };
        Ok(Self {
            rescan: time(DEV_RESCAN, file.and_then(|dev| dev.rescan))?,
            poll: time(DEV_POLL, file.and_then(|dev| dev.poll))?,
            stop_grace: time(DEV_STOP_GRACE, file.and_then(|dev| dev.stop_grace))?,
            ready: time(DEV_READY, file.and_then(|dev| dev.ready))?,
            desk_timeline_bytes,
        })
    }
}
