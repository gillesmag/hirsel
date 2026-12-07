use crate::operator_cli::config::{Declaration, SealedBinding, resolve_manifest};
use crate::sealed_store::{self, SecretMeta, Vault};
use hirsel_cli_args::{Request, SecretOption as Opt};
use hirsel_config_schema::host_v1::{Binding, DnsProviderSpec, FleetDnsSteering, Host};
use hirsel_core_ids::hex;
use hirsel_core_net::SecretSource;
use hirsel_core_net::host_envelope::{self, Key, PrivateBytes};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

type Error = Box<dyn std::error::Error>;

const DEFAULT_HOST_SETTINGS: &str = "/etc/hirsel/host.hcfg";

#[derive(Clone, Debug, PartialEq, Eq)]
struct BindingRow {
    name: String,
    status: &'static str,
    generation: Option<u64>,
    members: Vec<String>,
    policies: Vec<String>,
}

fn collect_dns_sealed(
    provider: &DnsProviderSpec,
    source: &str,
    out: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let binding = match provider {
        DnsProviderSpec::Cloudflare { token, .. } => token,
        DnsProviderSpec::Route53 { secret_key, .. } => secret_key,
    };
    if let Binding::Sealed(name) = binding {
        out.entry(name.clone())
            .or_default()
            .insert(source.to_owned());
    }
}

fn collect_host_config_sealed(host: &Host, out: &mut BTreeMap<String, BTreeSet<String>>) {
    if let Some(certs) = &host.certs {
        for entry in certs.dns.as_deref().unwrap_or_default() {
            collect_dns_sealed(&entry.provider, "host.certs.dns", out);
        }
    }
    if let Some(cred) = host
        .telemetry
        .as_ref()
        .and_then(|telemetry| telemetry.credential.as_deref())
        && let Some(SecretSource::Sealed(name)) = SecretSource::parse(cred)
    {
        out.entry(name.to_owned())
            .or_default()
            .insert("host.telemetry".to_owned());
    }
    if let Some(bucket) = &host.bucket
        && let Some(SecretSource::Sealed(name)) = SecretSource::parse(&bucket.cred)
    {
        out.entry(name.to_owned())
            .or_default()
            .insert("host.bucket".to_owned());
    }
    if let Some(edge) = &host.edge {
        for generation in &edge.kek {
            out.entry(format!("edge.{generation}"))
                .or_default()
                .insert("host.edge".to_owned());
        }
    }
}

fn host_settings_path(state: &Path, explicit: Option<&Path>) -> io::Result<Option<PathBuf>> {
    if let Some(path) = explicit {
        return Ok(Some(path.to_path_buf()));
    }
    let in_state = state.join("host.hcfg");
    if in_state.try_exists()? {
        return Ok(Some(in_state));
    }
    let installed_state = Path::new(crate::launcher::up::STATE);
    let is_installed_state = state == installed_state
        || state
            .canonicalize()
            .ok()
            .is_some_and(|path| path == installed_state);
    let default = Path::new(DEFAULT_HOST_SETTINGS);
    if is_installed_state && default.try_exists()? {
        return Ok(Some(default.to_path_buf()));
    }
    Ok(None)
}

fn host_sealed_bindings(
    state: &Path,
    explicit_settings: Option<&Path>,
) -> Result<BTreeMap<String, Vec<String>>, Error> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if let Some(path) = host_settings_path(state, explicit_settings)? {
        let host = hirsel_config_schema::read_file::<Host>(&path)?;
        collect_host_config_sealed(&host, &mut out);
    }
    let steering_path = state.join("identity").join("dns.hcfg");
    if steering_path.try_exists()? {
        let steering = hirsel_config_schema::read_file::<FleetDnsSteering>(&steering_path)?;
        collect_dns_sealed(&steering.provider, "host.identity.dns", &mut out);
    }
    Ok(out
        .into_iter()
        .map(|(name, sources)| (name, sources.into_iter().collect()))
        .collect())
}

fn reconcile(
    required: Vec<SealedBinding>,
    installed: &BTreeMap<String, SecretMeta>,
    host_bound: &BTreeMap<String, Vec<String>>,
) -> Vec<BindingRow> {
    let mut required_names = BTreeSet::new();
    let mut rows = Vec::with_capacity(required.len() + installed.len());
    for binding in required {
        required_names.insert(binding.name.clone());
        let (status, generation) = match installed.get(&binding.name) {
            Some(meta) => ("present", Some(meta.generation)),
            None => ("missing", None),
        };
        rows.push(BindingRow {
            name: binding.name,
            status,
            generation,
            members: binding.members,
            policies: binding.policies,
        });
    }
    for (name, meta) in installed {
        if required_names.contains(name.as_str()) || sealed_store::is_host_reserved(name) {
            continue;
        }
        if let Some(sources) = host_bound.get(name.as_str()) {
            rows.push(BindingRow {
                name: name.clone(),
                status: "host",
                generation: Some(meta.generation),
                members: sources.clone(),
                policies: Vec::new(),
            });
            continue;
        }
        rows.push(BindingRow {
            name: name.clone(),
            status: "stale",
            generation: Some(meta.generation),
            members: Vec::new(),
            policies: Vec::new(),
        });
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

fn render_manifest_status(
    vault: &Vault,
    state: &Path,
    manifest_arg: &Path,
    settings_arg: Option<&Path>,
    json: bool,
) -> Result<i32, Error> {
    let manifest_path = resolve_manifest(manifest_arg)?;
    let declaration = Declaration::read(&manifest_path, &[])?;
    let required = declaration.sealed_bindings()?;
    let host_bound = host_sealed_bindings(state, settings_arg)?;
    let (host, installed) = vault.inventory()?;
    let rows = reconcile(required, &installed, &host_bound);
    let present = rows.iter().filter(|row| row.status == "present").count();
    let missing = rows.iter().filter(|row| row.status == "missing").count();
    let stale = rows.iter().filter(|row| row.status == "stale").count();
    let host_count = rows.iter().filter(|row| row.status == "host").count();
    let ok = missing == 0;
    if json {
        use crate::operator_cli::finite::{
            Diagnostic, DiagnosticKind, Envelope, ExitClass, Failure, Refusal, RefusalCode,
            RetryPolicy,
        };
        let mut env = Envelope::read("secret status");
        env.set_result(serde_json::json!({
            "seal": host.mode,
            "recipient": host.recipient,
            "recovery": host.recovery,
            "manifest": manifest_path.display().to_string(),
            "summary": {
                "present": present,
                "missing": missing,
                "stale": stale,
                "host": host_count,
            },
            "bindings": rows.iter().map(|row| serde_json::json!({
                "name": row.name,
                "status": row.status,
                "generation": row.generation,
                "members": row.members,
                "policies": row.policies,
            })).collect::<Vec<_>>(),
        }));
        if !ok {
            let diags: Vec<Diagnostic> = rows
                .iter()
                .filter(|row| row.status == "missing")
                .map(|row| {
                    Diagnostic::error(
                        DiagnosticKind::Authority,
                        RefusalCode::CredentialsRequired,
                        format!("missing sealed secret `{}`", row.name),
                    )
                })
                .collect();
            let refusal = Refusal::new(
                RefusalCode::CredentialsRequired,
                ExitClass::Negative,
                format!("{missing} required sealed secret(s) missing"),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, diags));
        }
        return Ok(env.render(true));
    } else if rows.is_empty() {
        println!("No sealed secrets declared or installed.");
    } else {
        let name_w = rows
            .iter()
            .map(|row| row.name.len())
            .max()
            .unwrap_or(0)
            .max(4);
        let status_w = 7;
        let gen_w = 10;
        println!(
            "{:<name_w$}  {:<status_w$}  {:<gen_w$}  MEMBERS",
            "NAME", "STATUS", "GENERATION"
        );
        for row in &rows {
            let generation = row
                .generation
                .map(|g| g.to_string())
                .unwrap_or_else(|| "-".into());
            let members = if row.members.is_empty() {
                "-".into()
            } else {
                row.members.join(", ")
            };
            println!(
                "{:<name_w$}  {:<status_w$}  {:<gen_w$}  {members}",
                row.name, row.status, generation
            );
        }
    }
    Ok(if ok { 0 } else { 1 })
}

fn input(limit: usize, password: bool) -> Result<PrivateBytes, Error> {
    let stdin = io::stdin();
    let mut bytes = PrivateBytes::new(Vec::with_capacity(limit + 1));
    if stdin.is_terminal() {
        if !password {
            return Err("supply the binary input on standard input".into());
        }
        bytes = crate::host::secret_prompt::read(limit)?;
    } else {
        stdin
            .lock()
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)?;
    }
    if bytes.is_empty() || bytes.len() > limit {
        return Err("sealed input is empty or too large".into());
    }
    Ok(bytes)
}
fn key(text: &str) -> Result<Key, Error> {
    hex::decode(text)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| "expected a 32-byte public key in hex".into())
}
pub(crate) fn run(request: Request<Opt>) -> Result<i32, Error> {
    let mut state = None;
    let mut context = None;
    let mut manifest = None;
    let mut settings = None;
    let mut json = false;
    let mut recipient = None;
    let mut recovery = None;
    let mut encrypted = false;
    let mut generation = None;
    for opt in request.options {
        match opt {
            Opt::HostState(path) => state = Some(PathBuf::from(path)),
            Opt::Context(name) => context = Some(name),
            Opt::SecretManifest(path) => manifest = Some(PathBuf::from(path)),
            Opt::SettingsFile(path) => settings = Some(PathBuf::from(path)),
            Opt::Json => json = true,
            Opt::Recipient(value) => recipient = Some(key(&value)?),
            Opt::RecoveryRecipient(value) => recovery = Some(key(&value)?),
            Opt::SecretGeneration(value) => generation = Some(value.parse()?),
            Opt::Encrypted => encrypted = true,
        }
    }
    let command = request.command.name;
    let name = || request.positional.as_deref().ok_or("sealed name required");
    let recipient = || recipient.ok_or("--recipient HEX is required");
    if command == "secret recovery-public" {
        let private = input(32, false)?;
        let key =
            host_envelope::public(&private).map_err(|_| "expected a raw 32-byte recovery key")?;
        println!("{}", hex::encode(&key));
        return Ok(0);
    }
    if command == "secret encrypt" {
        if sealed_store::edge_number(name()?).is_some() {
            return Err("use secret edge-key to derive an edge generation".into());
        }
        let blob = sealed_store::encrypt(
            name()?,
            generation.ok_or("--generation N is required")?,
            &recipient()?,
            &input(sealed_store::MAX_VALUE, true)?,
        )?;
        hirsel_guard::output::stdout().lock().write_all(&blob)?;
        return Ok(0);
    }
    let state = match (state, context) {
        (Some(_), Some(_)) => return Err("choose --state or --context".into()),
        (Some(state), None) if command == "secret init" => crate::launcher::private_dir(state)?,
        (Some(state), None) => state,
        (None, context) => crate::operator_cli::secret_state(context.as_deref())?,
    };
    crate::operator::check_state(&state)?;
    let vault = Vault::at(&state);
    match command {
        "secret init" => {
            vault.init(recovery.ok_or("--recovery-recipient HEX is required")?)?;
            println!("{}", vault.status()?);
        }
        "secret status" => {
            if let Some(manifest_arg) = manifest.as_deref() {
                return render_manifest_status(
                    &vault,
                    &state,
                    manifest_arg,
                    settings.as_deref(),
                    json,
                );
            }
            if settings.is_some() {
                return Err("--settings requires --manifest".into());
            }
            if json {
                let (host, installed) = vault.inventory()?;
                let mut env = crate::operator_cli::finite::Envelope::read("secret status");
                env.set_result(serde_json::json!({
                    "seal": host.mode,
                    "recipient": host.recipient,
                    "recovery": host.recovery,
                    "secrets": installed
                        .into_iter()
                        .filter(|(name, _)| !sealed_store::is_host_reserved(name))
                        .map(|(name, meta)| serde_json::json!({
                            "name": name,
                            "generation": meta.generation,
                        }))
                        .collect::<Vec<_>>(),
                }));
                env.render(true);
            } else {
                println!("{}", vault.status()?);
            }
        }
        "secret recover" => {
            vault.recover(&input(32, false)?)?;
            println!("{}", vault.status()?);
        }
        "secret edge-key" => hirsel_guard::output::stdout()
            .lock()
            .write_all(&vault.edge_export(name()?.parse()?, &recipient()?)?)?,
        "secret set" | "secret rotate" => {
            let rotate = command == "secret rotate";
            let name = name()?;
            if sealed_store::is_store_backup_reserved(name) {
                return Err(sealed_store::refused_detail(format!(
                    "{name}: host-reserved store backup key"
                ))
                .into());
            }
            let ciphertext = if encrypted {
                input((sealed_store::MAX_VALUE + 2048) * 2, false)?.to_vec()
            } else {
                if sealed_store::edge_number(name).is_some() {
                    return Err("install an edge-key envelope with --encrypted".into());
                }
                sealed_store::encrypt(
                    name,
                    vault.next(name, rotate)?,
                    &vault.recipient()?,
                    &input(sealed_store::MAX_VALUE, true)?,
                )?
            };
            let generation = vault.install(name, &ciphertext, rotate)?;
            println!("{name} generation {generation}");
        }
        _ => return Err("unknown secret command".into()),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_sealed_bindings_collects_all_host_config_and_steering_sealed_refs() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("identity")).unwrap();
        std::fs::write(
            state.join("host.hcfg"),
            r#"host_v1.Host(
                edge: Some(EdgeSettings(kek: [1, 3])),
                certs: Some(CertSettings(
                    dns: Some([
                        DnsEntry(
                            name: "cf",
                            provider: Cloudflare(
                                zone_id: "zone-cf",
                                token: Sealed("cloudflare_dns_token"),
                            ),
                        ),
                        DnsEntry(
                            name: "r53",
                            provider: Route53(
                                hosted_zone: "Z123",
                                access_key_id: "AKIA",
                                secret_key: Sealed("route53_dns_secret"),
                            ),
                        ),
                        DnsEntry(
                            name: "env-dns",
                            provider: Cloudflare(
                                zone_id: "zone-env",
                                token: Environment("CF_TOKEN"),
                            ),
                        ),
                    ]),
                )),
                telemetry: Some(TelemetrySettings(
                    endpoint: Some("https://otel.example"),
                    credential: Some("sealed:otel_token"),
                )),
                bucket: Some(BucketCredentials(cred: "sealed:host_bucket_cred")),
            )"#,
        )
        .unwrap();
        std::fs::write(
            state.join("identity/dns.hcfg"),
            r#"host_v1.FleetDnsSteering(
                record_name: "edge.example",
                address_zone: "example",
                provider: Cloudflare(
                    zone_id: "zone-steer",
                    token: Sealed("steering_dns_token"),
                ),
                edges: [],
            )"#,
        )
        .unwrap();

        let host_bound = host_sealed_bindings(&state, None).unwrap();
        assert_eq!(
            host_bound.get("cloudflare_dns_token"),
            Some(&vec!["host.certs.dns".to_owned()])
        );
        assert_eq!(
            host_bound.get("route53_dns_secret"),
            Some(&vec!["host.certs.dns".to_owned()])
        );
        assert_eq!(
            host_bound.get("otel_token"),
            Some(&vec!["host.telemetry".to_owned()])
        );
        assert_eq!(
            host_bound.get("host_bucket_cred"),
            Some(&vec!["host.bucket".to_owned()])
        );
        assert_eq!(
            host_bound.get("steering_dns_token"),
            Some(&vec!["host.identity.dns".to_owned()])
        );
        assert_eq!(
            host_bound.get("edge.1"),
            Some(&vec!["host.edge".to_owned()])
        );
        assert_eq!(
            host_bound.get("edge.3"),
            Some(&vec!["host.edge".to_owned()])
        );
        assert!(!host_bound.contains_key("CF_TOKEN"));

        let required = vec![SealedBinding {
            name: "app_key".into(),
            members: vec!["web".into()],
            policies: vec!["mac".into()],
        }];
        let installed = BTreeMap::from([
            ("app_key".into(), SecretMeta { generation: 2 }),
            ("cloudflare_dns_token".into(), SecretMeta { generation: 1 }),
            ("fleet_bucket".into(), SecretMeta { generation: 1 }),
            (
                "store_backup_checkpoint".into(),
                SecretMeta { generation: 1 },
            ),
            ("store_backup_opener_1".into(), SecretMeta { generation: 1 }),
            ("stale_leftover".into(), SecretMeta { generation: 1 }),
        ]);
        let rows = reconcile(required, &installed, &host_bound);
        assert_eq!(
            rows,
            vec![
                BindingRow {
                    name: "app_key".into(),
                    status: "present",
                    generation: Some(2),
                    members: vec!["web".into()],
                    policies: vec!["mac".into()],
                },
                BindingRow {
                    name: "cloudflare_dns_token".into(),
                    status: "host",
                    generation: Some(1),
                    members: vec!["host.certs.dns".into()],
                    policies: Vec::new(),
                },
                BindingRow {
                    name: "stale_leftover".into(),
                    status: "stale",
                    generation: Some(1),
                    members: Vec::new(),
                    policies: Vec::new(),
                },
            ]
        );
    }
}
