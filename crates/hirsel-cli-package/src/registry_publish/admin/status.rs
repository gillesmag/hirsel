//! Plan, submit, and verify status operations against the release and status logs.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{signer, wire};
use super::{AdminOptions, Receipt, recovery_file};
use hirsel_envelope::RefusalCode;
use hirsel_pkg::package_content::parse_digest;
use hirsel_pkg::package_manifest::name::{Version, scoped};
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::{Client, now};
use hirsel_pkg_registry::registry_verify::notes::Log;
use hirsel_pkg_registry::registry_verify::status::{Disposition, Status};
use hirsel_pkg_registry::registry_verify::{Action, Release, ScopeBinding};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn run(verb: &str, operand: Option<&str>, opts: AdminOptions) -> Result<Receipt> {
    let (name, version) = operand
        .and_then(|operand| operand.rsplit_once('@'))
        .filter(|(name, _)| scoped(name))
        .and_then(|(name, version)| Version::parse(version).map(|version| (name, version)))
        .ok_or_else(|| {
            Refusal::usage("give a scoped package name and full version (NAME@VERSION)")
        })?;
    check_options(verb, &opts)?;
    let scratch = opts
        .dry_run
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let (scope, label) = name.rsplit_once('/').expect("scoped package");
    let client = store
        .registry()
        .package(name, None)
        .map_err(Refusal::usage)?;
    let time = now().map_err(Refusal::internal)?;
    let head = client.release_checkpoint(time).map_err(Refusal::trust)?;
    let history = client.scope_history(&head, scope).map_err(Refusal::trust)?;
    let release = history
        .releases
        .iter()
        .find(|release| release.id().name == name && *release.version() == version)
        .ok_or_else(|| {
            Refusal::refused(
                RefusalCode::RegistryInvalid,
                "no such release in the verified log",
            )
        })?;
    let binding = history
        .changes
        .last()
        .map(|change| &change.binding)
        .ok_or_else(|| Refusal::trust("the release has no verified scope binding"))?;
    let replay = client
        .status_replay(time, Some(&|| Ok(head.clone())))
        .map_err(Refusal::trust)?;
    let state = replay.state(release.root());
    let root = super::super::hex(&release.root().0);
    let (payload, osv, previous) = if verb == "takedown"
        && let Some(state) = state
        && let Disposition::TakenDown { reason, message } = &state.disposition
    {
        // The server can commit a terminal row before its CDN confirms the purge.
        // Repeat that exact intent to resume cleanup and obtain a receipt.
        let prior = client
            .status_entry(
                replay.checkpoint().expect("replayed status head"),
                state.last_index(),
            )
            .map_err(Refusal::trust)?;
        let requested = opts.reason.as_deref() == Some(reason)
            && opts.message.as_deref().unwrap_or("") == message;
        if !requested {
            return Err(Refusal::refused(
                RefusalCode::RegistryPredecessor,
                "the release already has a different legal removal",
            ));
        }
        if prior[0] != "takedown"
            || prior[1] != root
            || prior[3] != *reason
            || prior[4] != *message
            || (!prior[2].is_null() && prior[2].as_str().and_then(parse_digest).is_none())
        {
            return Err(Refusal::trust(
                "the terminal status does not match the verified leaf",
            ));
        }
        (
            json!([reason, message]),
            None,
            prior[2].as_str().map(str::to_owned),
        )
    } else {
        let (payload, osv) = payload(verb, &opts, release, state, time)?;
        let previous = state
            .and_then(Status::last_event)
            .map(|digest| super::super::hex(&digest));
        (payload, osv, previous)
    };
    let origin = client.route().origin().to_string();
    let legal = verb == "takedown";
    let intent = signer::Intent {
        origin: &origin,
        action: verb,
        scope,
        generation: if legal { 0 } else { binding.generation },
        root: Some(&root),
        body: json!([previous, payload]),
    };
    let digest = super::super::hex(&Sha256::digest(
        serde_json::to_vec(&intent.value()).map_err(Refusal::internal)?,
    ));
    let warnings = recovery_file(scope)
        .filter(|path| path.is_file())
        .map_or_else(Vec::new, |_| vec![contract::warning_recovery_on_disk()]);
    let mut report = json!({
        "verb": verb, "origin": origin, "name": name, "version": version.to_string(),
        "root": release.root().to_string(), "scope": scope, "generation": intent.generation.to_string(),
        "intent_digest": format!("sha256:{digest}"), "dry_run": opts.dry_run,
    });
    let mut human = vec![format!("{verb} {name}@{version} on {origin}")];
    if !warnings.is_empty() {
        human.push(format!(
            "warning: {}",
            RefusalCode::RegistryRecoveryOnDisk.as_str()
        ));
    }
    if opts.dry_run {
        report["plan"] = json!({"intent": intent.value(), "osv": osv.as_ref().map(|(doc, _)| doc), "log": "status"});
        human.push(format!("{}", report["plan"]));
        return Ok(Outcome::new(report, warnings, human).dry_run(true));
    }
    let signed = if legal {
        signer::sign_legal(&intent, client.route().legal_key(), opts.key)?
    } else {
        let action = match verb {
            "retire" => Action::Retire,
            "reinstate" => Action::Reinstate,
            "advise" => Action::Advise(label),
            _ => unreachable!("status command schema"),
        };
        let mut signers = signer::Signers::discover(opts.key, opts.agent_key)
            .map_err(super::super::signer_refusal)?;
        signers
            .authorize(
                &intent,
                &binding.grants,
                action,
                store.transport.agent().map_err(Refusal::trust)?,
            )
            .map_err(super::super::signer_refusal)?
    };
    let metadata = json!([intent.value(), signed.subject, signed.proof, [], []]);
    let locator = wire::submit_operation(
        &store,
        &client,
        Some(release.root()),
        &metadata,
        osv.as_ref().map(|(_, bytes)| bytes.as_slice()),
        &signed.proof,
    )?;
    let updated = client
        .after_submit()
        .status_replay(now().map_err(Refusal::internal)?, None)
        .map_err(Refusal::trust)?;
    let covering = updated
        .checkpoint()
        .ok_or_else(|| Refusal::trust("missing verified status checkpoint"))?;
    locator.check_head(&client, Log::Status, covering)?;
    let row = client
        .status_entry(covering, locator.index)
        .map_err(Refusal::trust)?;
    verify_row(
        &row,
        verb,
        &root,
        &previous,
        &payload,
        &signed.subject,
        &digest,
    )?;
    report["event"] = json!(locator.index.to_string());
    report["signer"] = signer_receipt(binding, &signed.subject, legal);
    human.push(format!("logged event {}", locator.index));
    human.push(format!("signer {}", signed.report));
    Ok(Outcome::new(report, warnings, human))
}

fn signer_receipt(binding: &ScopeBinding, subject: &Value, legal: bool) -> Value {
    let role = if legal {
        "legal"
    } else {
        binding
            .grants
            .iter()
            .find(|grant| grant.subject == *subject)
            .map(|grant| signer::role_name(&grant.role))
            .expect("the authorized grant")
    };
    let description = signer::ssh::fingerprint(subject);
    let (_, fingerprint) = description.split_once(' ').expect("kind and fingerprint");
    json!({"role": role, "kind": subject[0], "fingerprint": fingerprint})
}

fn verify_row(
    row: &Value,
    verb: &str,
    root: &str,
    previous: &Option<String>,
    payload: &Value,
    signer: &Value,
    digest: &str,
) -> Result<()> {
    let invalid = || Refusal::trust("verified status event does not match the authorized intent");
    let fields = row.as_array().ok_or_else(invalid)?;
    let payload = payload.as_array().expect("status intent payload");
    if fields.len() != 5 + payload.len()
        || fields[0] != verb
        || fields[1] != root
        || fields[2] != json!(previous)
        || fields[3..3 + payload.len()] != payload[..]
        || fields[fields.len() - 1][0] != *signer
        || fields[fields.len() - 1][1] != digest
    {
        return Err(invalid());
    }
    Ok(())
}

fn check_options(verb: &str, opts: &AdminOptions) -> Result<()> {
    let valid_reason = opts.reason.as_deref().is_some_and(|reason| {
        matches!(
            reason,
            "security" | "deprecated" | "invalid" | "renamed" | "other"
        )
    });
    match verb {
        "retire" if !valid_reason => Err(Refusal::usage(
            "--reason must be security, deprecated, invalid, renamed or other",
        )),
        "takedown" if opts.reason.as_deref().is_none_or(str::is_empty) => {
            Err(Refusal::usage("takedown requires --reason TEXT"))
        }
        "advise" if opts.osv.is_some() == opts.withdraw.is_some() => Err(Refusal::usage(
            "advise requires one of --osv FILE or --withdraw OSV-ID",
        )),
        _ => Ok(()),
    }
}

type Osv = (Value, Vec<u8>);

fn payload(
    verb: &str,
    opts: &AdminOptions,
    release: &Release,
    status: Option<&Status>,
    time: u64,
) -> Result<(Value, Option<Osv>)> {
    let disposition = status
        .map(|status| &status.disposition)
        .unwrap_or(&Disposition::Active);
    let invalid = || {
        Refusal::refused(
            RefusalCode::RegistryPredecessor,
            "the operation is incompatible with the current release status",
        )
    };
    if matches!(disposition, Disposition::TakenDown { .. }) {
        return Err(invalid());
    }
    let message = opts.message.as_deref().unwrap_or("");
    let payload = match verb {
        "retire" if *disposition == Disposition::Active => json!([opts.reason, message]),
        "reinstate" if matches!(disposition, Disposition::Retired { .. }) => json!([message]),
        "takedown" => json!([opts.reason, message]),
        "advise" => {
            let osv = advisory(opts, status, time)?;
            let digest = super::super::hex(&Sha256::digest(&osv.1));
            hirsel_pkg_registry::registry_verify::status::check_advisory(
                &osv.1,
                osv.0["id"].as_str().expect("checked OSV ID"),
                release,
            )
            .map_err(|error| match error {
                hirsel_pkg_registry::registry_verify::Error::AdvisoryJson => {
                    Refusal::internal("the OSV record was not written as RFC 8785 canonical JSON")
                }
                _ => Refusal::usage("OSV record must cover the exact package and version"),
            })?;
            return Ok((json!([osv.0["id"], digest]), Some(osv)));
        }
        _ => return Err(invalid()),
    };
    Ok((payload, None))
}

fn advisory(opts: &AdminOptions, status: Option<&Status>, time: u64) -> Result<Osv> {
    let mut doc: Value = if let Some(path) = opts.osv.as_deref() {
        let raw = super::read_regular(path, 1 << 20)?;
        serde_json::from_slice(&raw).map_err(|_| Refusal::usage("invalid OSV JSON"))?
    } else {
        let id = opts.withdraw.as_deref().expect("withdraw option");
        let bytes = status
            .and_then(|status| status.advisories.get(id))
            .ok_or_else(|| {
                Refusal::refused(
                    RefusalCode::RegistryInvalid,
                    "no active advisory with that ID",
                )
            })?;
        let mut doc: Value = serde_json::from_slice(bytes).map_err(Refusal::trust)?;
        let time = utc_timestamp(time)?;
        doc["modified"] = json!(time);
        doc["withdrawn"] = json!(time);
        doc
    };
    if doc["id"].as_str().is_none_or(str::is_empty) {
        return Err(Refusal::usage("the OSV record has no ID"));
    }
    let bytes = hirsel_compiler::canonical_json(&doc).map_err(|error| match error {
        hirsel_compiler::CanonicalError::Number(_) => {
            Refusal::usage(&format!("invalid OSV JSON: {error}"))
        }
        hirsel_compiler::CanonicalError::Sink => Refusal::internal(error),
    })?;
    Ok((doc, bytes.into_bytes()))
}

fn utc_timestamp(seconds: u64) -> Result<String> {
    let failure = || Refusal::internal("could not represent the current time as an OSV timestamp");
    let seconds = libc::time_t::try_from(seconds).map_err(|_| failure())?;
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // gmtime_r writes a UTC calendar value to our own buffer and returns null on overflow.
    let result = unsafe { libc::gmtime_r(&seconds, time.as_mut_ptr()) };
    if result.is_null() {
        return Err(failure());
    }
    let time = unsafe { time.assume_init() };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    ))
}
