//! Administration of a registry through its authenticated logs.

use super::contract::{self, Outcome, Refusal, Result};
use super::signer::ssh::fingerprint;
use hirsel_cli_args::{RegistryAdminOption, Request};
use hirsel_envelope::RefusalCode;
use hirsel_pkg::package_manifest::name::registry_scope;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use hirsel_pkg_registry::registry_verify::{Grant, Role};
use serde_json::{Value, json};
use std::path::PathBuf;

type ForgeAccount = (String, String, String);
type EnrollmentEvidence = (
    String,
    Option<String>,
    Option<ForgeAccount>,
    Value,
    Vec<serde::de::IgnoredAny>,
);

fn scope(request: Request<RegistryAdminOption>) -> Result<Outcome> {
    let scope = request
        .positional
        .as_deref()
        .filter(|scope| registry_scope(scope))
        .ok_or_else(|| {
            Refusal::usage("registry scope requires a scope of the form HOST or HOST/TENANT")
        })?;
    let store = PackageSources::new(None).map_err(Refusal::internal)?;
    let client = store.registry().scope(scope).map_err(Refusal::usage)?;
    let now = now().map_err(Refusal::internal)?;
    let head = client.release_checkpoint(now).map_err(Refusal::trust)?;
    let history = client.scope_history(&head, scope).map_err(Refusal::trust)?;
    let Some((initial, current)) = history.changes.first().zip(history.changes.last()) else {
        return Err(
            Refusal::refused(RefusalCode::RegistryAuthority, "the scope is unclaimed")
                .field("scope", json!(scope)),
        );
    };
    let evidence = initial.evidence.ok_or_else(invalid_evidence)?;
    let raw = client
        .evidence(evidence, 64 << 20)
        .map_err(Refusal::trust)?;
    let (channel, list, account, enrollment, _fetches): EnrollmentEvidence =
        serde_json::from_slice(&raw).map_err(|_| invalid_evidence())?;
    let origin = client.route().origin().to_string();
    if enrollment
        != json!([
            "hirsel-enroll-v1",
            origin,
            scope,
            history.initial_grants_wire
        ])
        || !valid_channel(&channel, list.as_deref(), account.as_ref())
    {
        return Err(invalid_evidence());
    }
    let mode = if client.route().preview() {
        "preview"
    } else {
        "witnessed"
    };
    let mut warnings = Vec::new();
    if list.as_deref() == Some("login") {
        warnings.push(contract::warning_login_key_proof());
    }
    if recovery_file(scope).is_some_and(|path| path.is_file()) {
        warnings.push(contract::warning_recovery_on_disk());
    }
    if current
        .binding
        .grants
        .iter()
        .any(|grant| grant.role == Role::Owner && grant.subject[0] != "ml-dsa-65")
    {
        warnings.push(contract::warning_classical_owner());
    }
    let proof = json!({
        "channel": channel,
        "list": list,
        "account": account,
        "digest": format!("sha256:{}", hirsel_core_ids::hex::encode(&evidence)),
    });
    let history_rows = history
        .changes
        .iter()
        .map(|change| {
            json!({
                "generation": change.binding.generation.to_string(),
                "leaf": change.index.to_string(),
                "time": change.time.to_string(),
                "grants": change.binding.grants.iter().map(grant_receipt).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let packages = history
        .releases
        .iter()
        .map(|release| {
            json!({
                "name": release.id().name,
                "version": release.version().to_string(),
                "root": release.root().to_string(),
                "release": release.index().to_string(),
            })
        })
        .collect::<Vec<_>>();
    let grants = current
        .binding
        .grants
        .iter()
        .map(grant_receipt)
        .collect::<Vec<_>>();
    let generation = current.binding.generation.to_string();
    let mut human = vec![
        format!("{scope} on {origin} ({mode})"),
        format!("proof {channel}"),
        format!("generation {generation}"),
    ];
    for grant in &grants {
        human.push(format!("  {grant}"));
    }
    for change in &history_rows {
        human.push(format!("  {change}"));
    }
    for package in &packages {
        human.push(format!("  {package}"));
    }
    for warning in &warnings {
        human.push(format!("warning: {}", warning.code.as_str()));
    }
    Ok(Outcome::new(
        json!({
            "verb": "scope", "origin": origin, "mode": mode,
            "scope": {"name": scope, "generation": generation, "proof": proof, "grants": grants},
            "witnesses": client.route().witnesses(), "history": history_rows, "packages": packages,
        }),
        warnings,
        human,
    ))
}

fn invalid_evidence() -> Refusal {
    Refusal::trust("invalid scope enrollment evidence")
}

fn valid_channel(channel: &str, list: Option<&str>, account: Option<&ForgeAccount>) -> bool {
    let valid_account = account.is_some_and(|(kind, base, id)| {
        matches!(kind.as_str(), "github" | "gitlab" | "forgejo")
            && base.parse::<ureq::http::Uri>().ok().is_some_and(|uri| {
                uri.scheme_str() == Some("https") && uri.host().is_some() && uri.query().is_none()
            })
            && !base.contains(['@', '#'])
            && hirsel_pkg_registry::registry_verify::decimal(id).is_some_and(|id| id > 0)
    });
    match channel {
        "forge-keys" => matches!(list, Some("signing" | "login")) && valid_account,
        "forge-bio" | "forge-org" => list.is_none() && valid_account,
        "dns" | "https" | "self-certified" => list.is_none() && account.is_none(),
        _ => false,
    }
}

fn grant_receipt(grant: &Grant) -> Value {
    let fingerprint = fingerprint(&grant.subject);
    let (_, fingerprint) = fingerprint.split_once(' ').expect("kind and fingerprint");
    let mut value = json!({"kind": grant.subject[0], "fingerprint": fingerprint});
    match &grant.role {
        Role::Owner => value["role"] = json!("owner"),
        Role::Publisher { packages, advise } => {
            value["role"] = json!("publisher");
            value["packages"] = json!(packages);
            value["actions"] = if *advise {
                json!(["advise", "publish"])
            } else {
                json!(["publish"])
            };
        }
    }
    if grant.subject[0] == "oidc" {
        for (i, field) in ["issuer", "repo_id", "workflow", "environment"]
            .into_iter()
            .enumerate()
        {
            value[field] = grant.subject[i + 1].clone();
        }
    }
    value
}

fn recovery_file(scope: &str) -> Option<PathBuf> {
    super::enrollment::Paths::for_scope(scope).map(|paths| paths.recovery)
}

mod ci;
mod enroll;
mod rebind;
mod status;
mod watch;
mod whoami;

type Receipt = Outcome;

#[derive(Default)]
struct AdminOptions {
    key: Option<String>,
    agent_key: Option<String>,
    owners: Vec<String>,
    publishers: Vec<String>,
    generate_owner: bool,
    generate_recovery: bool,
    resume: Option<String>,
    dry_run: bool,
    yes: bool,
    wait: Option<String>,
    self_certified: bool,
    agent: Option<String>,
    workflow: Option<String>,
    role: Option<String>,
    labels: Option<String>,
    advise: bool,
    forge: Option<String>,
    environment: Option<String>,
    reason: Option<String>,
    message: Option<String>,
    osv: Option<String>,
    withdraw: Option<String>,
    code_file: Option<String>,
    revoke: Vec<String>,
    expect: Vec<String>,
    retire_unexpected: bool,
}

impl From<Vec<RegistryAdminOption>> for AdminOptions {
    fn from(options: Vec<RegistryAdminOption>) -> Self {
        use RegistryAdminOption::*;
        let mut opts = Self::default();
        for option in options {
            match option {
                Json => (),
                SignerKey(path) => opts.key = Some(path),
                SignerAgentKey(fingerprint) => opts.agent_key = Some(fingerprint),
                RegistryOwner(path) => opts.owners.push(path),
                RegistryPublisher(path) => opts.publishers.push(path),
                RegistryGenerateOwner => opts.generate_owner = true,
                RegistryGenerateRecovery => opts.generate_recovery = true,
                RegistryResume(scope) => opts.resume = Some(scope),
                RegistryDryRun => opts.dry_run = true,
                RegistryYes => opts.yes = true,
                RegistryWait(duration) => opts.wait = Some(duration),
                RegistrySelfCertified => opts.self_certified = true,
                RegistryAgent(fingerprint) => opts.agent = Some(fingerprint),
                RegistryCi(workflow) => opts.workflow = Some(workflow),
                RegistryRole(role) => opts.role = Some(role),
                RegistryLabels(labels) => opts.labels = Some(labels),
                RegistryAdvise => opts.advise = true,
                RegistryForge(forge) => opts.forge = Some(forge),
                RegistryEnvironment(environment) => opts.environment = Some(environment),
                RegistryReason(reason) => opts.reason = Some(reason),
                RegistryMessage(message) => opts.message = Some(message),
                RegistryOsv(file) => opts.osv = Some(file),
                RegistryWithdraw(id) => opts.withdraw = Some(id),
                RegistryCodeFile(path) => opts.code_file = Some(path),
                RegistryRevoke(fingerprint) => opts.revoke.push(fingerprint),
                RegistryExpect(fingerprint) => opts.expect.push(fingerprint),
                RegistryRetireUnexpected => opts.retire_unexpected = true,
            }
        }
        opts
    }
}

pub fn run(request: Request<RegistryAdminOption>) -> Result<Receipt> {
    if request.command.name == "registry scope" {
        return scope(request);
    }
    let opts = AdminOptions::from(request.options);
    if opts.key.is_some() && opts.agent_key.is_some() {
        return Err(Refusal::usage("choose one of --key and --agent-key"));
    }
    let operand = request.positional.as_deref();
    match request
        .command
        .name
        .strip_prefix("registry ")
        .expect("registry administration")
    {
        "enroll" => enroll::enroll(operand, opts),
        "recover" => enroll::recover(operand, opts),
        "ci init" => ci::run(opts),
        "whoami" => whoami::run(opts),
        "watch" => {
            let scopes = request
                .positional
                .into_iter()
                .chain(request.arguments)
                .collect::<Vec<_>>();
            watch::run(&scopes, opts)
        }
        verb @ ("grant" | "revoke") => rebind::run(
            verb,
            scope_operand(operand)?,
            request.arguments.first().map(String::as_str),
            opts,
        ),
        verb @ ("retire" | "reinstate" | "advise" | "takedown") => status::run(verb, operand, opts),
        _ => unreachable!("registry admin schema"),
    }
}

fn scope_operand(operand: Option<&str>) -> Result<&str> {
    operand
        .filter(|scope| registry_scope(scope))
        .ok_or_else(|| Refusal::usage("give a scope of the form HOST or HOST/TENANT"))
}

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn read_regular(path: &str, limit: usize) -> Result<Vec<u8>> {
    read_regular_optional(std::path::Path::new(path), limit)?
        .ok_or_else(|| Refusal::usage("the requested input file does not exist"))
}

fn read_regular_optional(path: &std::path::Path, limit: usize) -> Result<Option<Vec<u8>>> {
    use std::{
        fs::File,
        io::{self, Read},
        os::unix::fs::OpenOptionsExt,
    };
    let failure = || Refusal::usage("cannot read the requested regular input file");
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(failure()),
    };
    if !file.metadata().map_err(|_| failure())?.is_file() {
        return Err(failure());
    }
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| failure())?;
    if bytes.len() > limit {
        return Err(Refusal::usage(
            "the requested input file exceeds its size limit",
        ));
    }
    Ok(Some(bytes))
}
