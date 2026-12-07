//! Front DNS A/AAAA record reconciliation using the host's configured `host.certs.dns` provider.
mod providers;

use crate::launch_settings;
use hirsel_cli_args::{FrontOption as Opt, Request};
use hirsel_cli_launcher::operator_cli::config::{Declaration, resolve_manifest};
use hirsel_config_schema::host_v1::{DnsEntry, DnsProviderSpec, Host};
use hirsel_core_net::host_envelope::PrivateBytes;
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

type Error = Box<dyn std::error::Error>;

const DEFAULT_HOST_SETTINGS: &str = "/etc/hirsel/host.hcfg";
const CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";
const ROUTE53_API_BASE: &str = "https://route53.amazonaws.com";
const DEFAULT_TTL: u32 = 60;
const CLOUDFLARE_PROXIED_TTL: u32 = 1;
const MAX_TTL: u32 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordKind {
    A,
    Aaaa,
}

impl RecordKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpsertAction {
    Created,
    Updated,
    Unchanged,
}

impl UpsertAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Addresses {
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
}

impl Addresses {
    fn parse(raw: &str) -> Result<Self, Error> {
        let mut ipv4 = None;
        let mut ipv6 = None;
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return Err("--address expects non-empty IPv4 and/or IPv6 addresses".into());
            }
            let ip: IpAddr = trimmed
                .parse()
                .map_err(|_| format!("invalid IP address in --address: {trimmed:?}"))?;
            match ip {
                IpAddr::V4(v4) => {
                    if ipv4.replace(v4).is_some() {
                        return Err("--address accepts at most one IPv4 (A) address".into());
                    }
                }
                IpAddr::V6(v6) => {
                    if ipv6.replace(v6).is_some() {
                        return Err("--address accepts at most one IPv6 (AAAA) address".into());
                    }
                }
            }
        }
        if ipv4.is_none() && ipv6.is_none() {
            return Err("--address requires at least one IPv4 or IPv6 address".into());
        }
        Ok(Self { ipv4, ipv6 })
    }

    fn targets(&self) -> Vec<(RecordKind, IpAddr)> {
        let mut out = Vec::with_capacity(2);
        if let Some(v4) = self.ipv4 {
            out.push((RecordKind::A, IpAddr::V4(v4)));
        }
        if let Some(v6) = self.ipv6 {
            out.push((RecordKind::Aaaa, IpAddr::V6(v6)));
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordOutcome {
    pub name: String,
    pub record_type: RecordKind,
    pub address: String,
    pub ttl: u32,
    pub proxied: Option<bool>,
    pub provider: String,
    pub action: UpsertAction,
    pub record_id: Option<String>,
}

pub(crate) fn run(request: Request<Opt>) -> Result<i32, Error> {
    run_with_base_url(request, None)
}

pub(crate) fn run_with_base_url(
    request: Request<Opt>,
    api_base_override: Option<&str>,
) -> Result<i32, Error> {
    if request.command.name != "front add" {
        return Err(format!("unknown front command: {}", request.command.name).into());
    }
    let mut address_raw = None;
    let mut ttl_raw = None;
    let mut proxied = false;
    let mut provider_name = None;
    let mut manifest = None;
    let mut settings_path = None;
    let mut state_arg = None;
    let mut context_arg = None;
    let mut json = false;
    for opt in request.options {
        match opt {
            Opt::FrontAddress(v) => address_raw = Some(v),
            Opt::FrontTtl(v) => ttl_raw = Some(v),
            Opt::FrontProxied => proxied = true,
            Opt::FrontProvider(v) => provider_name = Some(v),
            Opt::FrontManifest(v) => manifest = Some(PathBuf::from(v)),
            Opt::SettingsFile(v) => settings_path = Some(PathBuf::from(v)),
            Opt::HostState(v) => state_arg = Some(PathBuf::from(v)),
            Opt::Context(v) => context_arg = Some(v),
            Opt::Json => json = true,
        }
    }
    let positional_names: Vec<String> = request
        .positional
        .into_iter()
        .chain(request.arguments)
        .collect();
    let raw_names = match (positional_names.is_empty(), manifest.as_deref()) {
        (true, None) => {
            return Err("front add requires one or more front NAMEs or --manifest PATH".into());
        }
        (false, Some(_)) => {
            return Err("pass front NAMEs or --manifest PATH, not both".into());
        }
        (false, None) => positional_names,
        (true, Some(manifest_arg)) => {
            let manifest_path = resolve_manifest(manifest_arg)?;
            let declaration = Declaration::read(&manifest_path, &[])?;
            let names = declaration.front_names();
            if names.is_empty() {
                return Err(format!(
                    "manifest {} declares no DNS front names",
                    manifest_path.display()
                )
                .into());
            }
            names
        }
    };
    let names = normalize_names(&raw_names)?;
    let addresses = Addresses::parse(
        address_raw
            .as_deref()
            .ok_or("--address A[,AAAA] is required")?,
    )?;
    let explicit_ttl = ttl_raw.as_deref().map(parse_ttl).transpose()?;
    let state = resolve_state(state_arg, context_arg)?;
    let (settings_file, host) = load_host_settings(settings_path.as_deref(), state.as_deref())?;
    let certs = host.certs.as_ref().ok_or_else(|| {
        format!(
            "{}: host.certs.dns is not configured",
            settings_file.display()
        )
    })?;
    launch_settings::check_certs(certs)?;
    let entries = certs.dns.as_deref().unwrap_or_default();
    if entries.is_empty() {
        return Err(format!(
            "{}: host.certs.dns has no DNS provider entries",
            settings_file.display()
        )
        .into());
    }
    let relative_to = settings_file.parent();
    let targets = addresses.targets();
    let mut outcomes = Vec::with_capacity(names.len() * targets.len());
    for name in &names {
        let entry = select_dns_entry(entries, name, provider_name.as_deref())?;
        let (ttl, effective_proxied) =
            validate_provider_options(&entry.provider, explicit_ttl, proxied)?;
        let credential =
            launch_settings::resolve_dns_credential(state.as_deref(), &entry.provider, relative_to)
                .map_err(|e| format!("DNS provider {:?} credential: {e}", entry.name))?;
        let secret = credential_str(&credential)?;
        for &(kind, ip) in &targets {
            let (action, record_id) = match &entry.provider {
                DnsProviderSpec::Cloudflare { zone_id, .. } => providers::upsert_cloudflare(
                    api_base_override.unwrap_or(CLOUDFLARE_API_BASE),
                    zone_id,
                    secret,
                    name,
                    kind,
                    ip,
                    ttl,
                    effective_proxied.expect("cloudflare proxied flag"),
                )?,
                DnsProviderSpec::Route53 {
                    hosted_zone,
                    access_key_id,
                    ..
                } => providers::upsert_route53(
                    api_base_override.unwrap_or(ROUTE53_API_BASE),
                    hosted_zone,
                    access_key_id,
                    secret,
                    name,
                    kind,
                    ip,
                    ttl,
                )?,
            };
            outcomes.push(RecordOutcome {
                name: name.clone(),
                record_type: kind,
                address: ip.to_string(),
                ttl,
                proxied: effective_proxied,
                provider: entry.name.clone(),
                action,
                record_id,
            });
        }
    }
    render_outcomes(&outcomes, json);
    Ok(0)
}

fn parse_ttl(raw: &str) -> Result<u32, Error> {
    let ttl: u32 = raw
        .parse()
        .map_err(|_| format!("invalid --ttl {raw:?}: expected integer seconds 1..={MAX_TTL}"))?;
    if ttl == 0 || ttl > MAX_TTL {
        return Err(format!("invalid --ttl {ttl}: expected 1..={MAX_TTL} seconds").into());
    }
    Ok(ttl)
}

fn validate_provider_options(
    provider: &DnsProviderSpec,
    explicit_ttl: Option<u32>,
    proxied: bool,
) -> Result<(u32, Option<bool>), Error> {
    match provider {
        DnsProviderSpec::Cloudflare { .. } => {
            if proxied {
                if let Some(ttl) = explicit_ttl
                    && ttl != CLOUDFLARE_PROXIED_TTL
                {
                    return Err(
                        "--proxied requires automatic TTL on Cloudflare (omit --ttl or pass --ttl 1)"
                            .into(),
                    );
                }
                Ok((CLOUDFLARE_PROXIED_TTL, Some(true)))
            } else {
                Ok((explicit_ttl.unwrap_or(DEFAULT_TTL), Some(false)))
            }
        }
        DnsProviderSpec::Route53 { .. } => {
            if proxied {
                return Err("Route 53 does not support --proxied".into());
            }
            Ok((explicit_ttl.unwrap_or(DEFAULT_TTL), None))
        }
    }
}

fn normalize_names(raw: &[String]) -> Result<Vec<String>, Error> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for candidate in raw {
        let canonical = validate_front_name(candidate)?;
        if seen.insert(canonical.clone()) {
            out.push(canonical);
        }
    }
    Ok(out)
}

fn validate_front_name(raw: &str) -> Result<String, Error> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(format!("invalid front DNS name: {raw:?}").into());
    }
    if trimmed.parse::<IpAddr>().is_ok() {
        return Err(format!("front DNS name {raw:?} must be a hostname, not an IP address").into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let bare = lower.strip_prefix("*.").unwrap_or(&lower);
    let labels: Vec<&str> = bare.split('.').collect();
    if labels.len() < 2 {
        return Err(
            format!("invalid front DNS name {raw:?}: expected a qualified domain name").into(),
        );
    }
    for label in labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("invalid front DNS name: {raw:?}").into());
        }
    }
    Ok(lower)
}

fn resolve_state(
    state: Option<PathBuf>,
    context: Option<String>,
) -> Result<Option<PathBuf>, Error> {
    match (state, context) {
        (Some(_), Some(_)) => Err("choose --state or --context".into()),
        (Some(path), None) => {
            crate::operator::check_state(&path)?;
            Ok(Some(path))
        }
        (None, Some(name)) => {
            let path = hirsel_cli_launcher::operator_cli::secret_state(Some(&name))?;
            crate::operator::check_state(&path)?;
            Ok(Some(path))
        }
        (None, None) => match hirsel_cli_launcher::operator_cli::secret_state(None) {
            Ok(path) => {
                crate::operator::check_state(&path)?;
                Ok(Some(path))
            }
            Err(_) => Ok(None),
        },
    }
}

fn load_host_settings(
    explicit: Option<&Path>,
    state: Option<&Path>,
) -> Result<(PathBuf, Host), Error> {
    let path = if let Some(path) = explicit {
        path.to_path_buf()
    } else if let Some(state_dir) = state {
        let in_state = state_dir.join("host.hcfg");
        if in_state.try_exists()? {
            in_state
        } else if state_dir == Path::new(crate::launcher::up::STATE)
            && Path::new(DEFAULT_HOST_SETTINGS).try_exists()?
        {
            PathBuf::from(DEFAULT_HOST_SETTINGS)
        } else {
            return Err(format!(
                "no host settings at {}; pass --settings FILE or configure host.certs.dns",
                in_state.display()
            )
            .into());
        }
    } else if Path::new(DEFAULT_HOST_SETTINGS).try_exists()? {
        PathBuf::from(DEFAULT_HOST_SETTINGS)
    } else {
        return Err(format!(
            "no host settings at {DEFAULT_HOST_SETTINGS}; pass --settings FILE or --state DIR"
        )
        .into());
    };
    let host = hirsel_config_schema::read_file::<Host>(&path)?;
    Ok((path, host))
}

fn select_dns_entry<'a>(
    entries: &'a [DnsEntry],
    front_name: &str,
    explicit: Option<&str>,
) -> Result<&'a DnsEntry, Error> {
    let available = || {
        entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(wanted) = explicit {
        return entries
            .iter()
            .find(|entry| entry.name == wanted)
            .ok_or_else(|| {
                format!(
                    "DNS provider {wanted:?} not found in host.certs.dns (available: {})",
                    available()
                )
                .into()
            });
    }
    let bare = front_name.trim_end_matches('.').to_ascii_lowercase();
    let bare = bare.strip_prefix("*.").unwrap_or(&bare);
    let mut best: Option<(usize, &DnsEntry)> = None;
    for entry in entries {
        let zone = entry.name.trim_end_matches('.').to_ascii_lowercase();
        let matches = bare == zone || bare.ends_with(&format!(".{zone}"));
        if matches && best.is_none_or(|(len, _)| zone.len() > len) {
            best = Some((zone.len(), entry));
        }
    }
    if let Some((_, entry)) = best {
        return Ok(entry);
    }
    if entries.len() == 1 {
        return Ok(&entries[0]);
    }
    Err(format!(
        "no host.certs.dns entry matches {front_name:?} by zone suffix; pass --provider NAME (available: {})",
        available()
    )
    .into())
}

fn credential_str(bytes: &PrivateBytes) -> Result<&str, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| "DNS credential must be valid UTF-8")?;
    if text.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err("DNS credential contains invalid control characters".into());
    }
    Ok(text)
}

fn render_outcomes(outcomes: &[RecordOutcome], json: bool) {
    let created = outcomes
        .iter()
        .filter(|r| r.action == UpsertAction::Created)
        .count();
    let updated = outcomes
        .iter()
        .filter(|r| r.action == UpsertAction::Updated)
        .count();
    let unchanged = outcomes
        .iter()
        .filter(|r| r.action == UpsertAction::Unchanged)
        .count();
    if json {
        use hirsel_cli_output::{ContractMode, Effect, Envelope};
        let mut env = Envelope::read("front add");
        env.contract = ContractMode::Execute;
        env.set_result(serde_json::json!({
            "summary": {
                "created": created,
                "updated": updated,
                "unchanged": unchanged,
            },
            "records": outcomes.iter().map(|r| serde_json::json!({
                "name": r.name,
                "type": r.record_type.as_str(),
                "address": r.address,
                "ttl": r.ttl,
                "proxied": r.proxied,
                "provider": r.provider,
                "action": r.action.as_str(),
                "id": r.record_id,
            })).collect::<Vec<_>>(),
        }));
        let effect = if created > 0 || updated > 0 {
            Effect::Committed
        } else {
            Effect::None
        };
        env.set_outcome("Reconciled", effect);
        env.render(true);
        return;
    }
    let name_w = outcomes
        .iter()
        .map(|r| r.name.len())
        .max()
        .unwrap_or(0)
        .max(4);
    let addr_w = outcomes
        .iter()
        .map(|r| r.address.len())
        .max()
        .unwrap_or(0)
        .max(7);
    println!(
        "{:<name_w$}  {:<4}  {:<addr_w$}  {:<5}  {:<9}  PROVIDER",
        "NAME", "TYPE", "ADDRESS", "TTL", "ACTION"
    );
    for row in outcomes {
        println!(
            "{:<name_w$}  {:<4}  {:<addr_w$}  {:<5}  {:<9}  {}",
            row.name,
            row.record_type.as_str(),
            row.address,
            row.ttl,
            row.action.as_str(),
            row.provider
        );
    }
}
