use crate::operator_cli::config::{Declaration, SealedBinding, resolve_manifest};
use crate::sealed_store::{self, SecretMeta, Vault};
use hirsel_cli_args::{Request, SecretOption as Opt};
use hirsel_core_ids::hex;
use hirsel_core_net::host_envelope::{self, Key, PrivateBytes};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

type Error = Box<dyn std::error::Error>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct BindingRow {
    name: String,
    status: &'static str,
    generation: Option<u64>,
    members: Vec<String>,
    policies: Vec<String>,
}

fn reconcile(
    required: Vec<SealedBinding>,
    installed: &BTreeMap<String, SecretMeta>,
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
    json: bool,
) -> Result<i32, Error> {
    let manifest_path = resolve_manifest(manifest_arg)?;
    let declaration = Declaration::read(&manifest_path, &[])?;
    let required = declaration.sealed_bindings(state)?;
    let (host, installed) = vault.inventory()?;
    let rows = reconcile(required, &installed);
    let present = rows.iter().filter(|row| row.status == "present").count();
    let missing = rows.iter().filter(|row| row.status == "missing").count();
    let stale = rows.iter().filter(|row| row.status == "stale").count();
    let ok = missing == 0;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "seal": host.mode,
                "recipient": host.recipient,
                "recovery": host.recovery,
                "manifest": manifest_path.display().to_string(),
                "ok": ok,
                "summary": {
                    "present": present,
                    "missing": missing,
                    "stale": stale,
                },
                "bindings": rows.iter().map(|row| serde_json::json!({
                    "name": row.name,
                    "status": row.status,
                    "generation": row.generation,
                    "members": row.members,
                    "policies": row.policies,
                })).collect::<Vec<_>>(),
            })
        );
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
        io::stdout().lock().write_all(&blob)?;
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
                return render_manifest_status(&vault, &state, manifest_arg, json);
            }
            if json {
                let (host, installed) = vault.inventory()?;
                println!(
                    "{}",
                    serde_json::json!({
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
                    })
                );
            } else {
                println!("{}", vault.status()?);
            }
        }
        "secret recover" => {
            vault.recover(&input(32, false)?)?;
            println!("{}", vault.status()?);
        }
        "secret edge-key" => io::stdout()
            .lock()
            .write_all(&vault.edge_export(name()?.parse()?, &recipient()?)?)?,
        "secret set" | "secret rotate" => {
            let rotate = command == "secret rotate";
            let name = name()?;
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
