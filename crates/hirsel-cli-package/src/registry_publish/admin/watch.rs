//! Verify both log heads before reporting events or advancing the watch cursor.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{signer::Signers, signer_refusal};
use super::{AdminOptions, Receipt, rebind, scope_operand, status};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hex::decode_lower_32;
use hirsel_pkg::package_content::Root;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use hirsel_pkg_registry::registry_verify::notes::Log;
use hirsel_pkg_registry::registry_verify::status::Disposition;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct Cursor {
    release: Vec<u8>,
    status: Vec<u8>,
}

pub(super) fn run(scopes: &[String], opts: AdminOptions) -> Result<Receipt> {
    if scopes.is_empty() {
        return Err(Refusal::usage("watch requires at least one scope"));
    }
    let scopes = scopes
        .iter()
        .map(|scope| scope_operand(Some(scope)))
        .collect::<Result<BTreeSet<_>>>()?;
    let state = super::absolute("XDG_STATE_HOME")
        .or_else(|| super::absolute("HOME").map(|home| home.join(".local/state")))
        .ok_or_else(|| Refusal::usage("watch needs an absolute XDG_STATE_HOME or HOME"))?
        .join("hirsel/watch");
    let scratch = opts
        .dry_run
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    if !opts.dry_run {
        std::fs::create_dir_all(&state).map_err(Refusal::internal)?;
    }
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let agent = store.transport.agent().map_err(Refusal::trust)?;
    let mut signers =
        Signers::discover(opts.key.clone(), opts.agent_key.clone()).map_err(signer_refusal)?;
    use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
    if opts.expect.iter().any(|text| {
        !text
            .strip_prefix("SHA256:")
            .and_then(|value| STANDARD_NO_PAD.decode(value).ok())
            .is_some_and(|bytes| bytes.len() == 32)
    }) {
        return Err(Refusal::usage(
            "--expect requires a SHA256: subject fingerprint",
        ));
    }
    let expected = if opts.expect.is_empty() {
        signers
            .discovered(agent)
            .map_err(signer_refusal)?
            .iter()
            .flat_map(|(subject, _)| super::whoami::lookup_subjects(subject))
            .map(|subject| rebind::fingerprint(&subject))
            .collect()
    } else {
        opts.expect.iter().cloned().collect::<BTreeSet<_>>()
    };
    let mut rows = Vec::new();
    let mut origins = BTreeSet::new();
    let mut warnings = Vec::new();
    for scope in scopes {
        let client = store.registry().scope(scope).map_err(Refusal::usage)?;
        let origin = client.route().origin().to_string();
        origins.insert(origin.clone());
        if super::recovery_file(scope).is_some_and(|path| path.is_file()) {
            warnings.push(contract::warning_recovery_on_disk());
        }
        let route = client.route().trust_digest();
        let hash = ContentHash::of_parts(
            "hirsel.registry-watch.v1",
            [scope.as_bytes(), origin.as_bytes(), route.as_slice()],
        );
        let path = state.join(hash.to_string());
        let lock = if opts.dry_run {
            None
        } else {
            Some(lock(&path)?)
        };
        let cursor = match super::read_regular_optional(&path, 1 << 20)? {
            Some(bytes) => Some(serde_json::from_slice::<Cursor>(&bytes).map_err(Refusal::trust)?),
            None => None,
        };
        let time = now().map_err(Refusal::internal)?;
        let replay = client.status_replay(time, None).map_err(Refusal::trust)?;
        // A release precedes every status event for that root. Read its log after the
        // status head so racing releases cannot disappear behind the status cursor.
        let release_head = client.release_checkpoint(time).map_err(Refusal::trust)?;
        let status_head = replay
            .checkpoint()
            .ok_or_else(|| Refusal::trust("missing status head"))?;
        let (after_release, after_status) = match &cursor {
            Some(cursor) => (
                client
                    .check_history(&release_head, Log::Release, &cursor.release)
                    .map_err(Refusal::trust)?,
                client
                    .check_history(status_head, Log::Status, &cursor.status)
                    .map_err(Refusal::trust)?,
            ),
            None => (0, 0),
        };
        let history = client
            .scope_history(&release_head, scope)
            .map_err(Refusal::trust)?;
        let known_roots = history
            .releases
            .iter()
            .map(|release| (release.root(), release))
            .collect::<BTreeMap<_, _>>();
        let mut events = Vec::new();
        let mut stray = Vec::new();
        for (index, row) in client
            .log_entries(
                &release_head,
                Log::Release,
                after_release,
                |row| match row[0].as_str() {
                    Some("scope-rebind") => row[1] == scope,
                    Some("release") => row[1]
                        .as_str()
                        .and_then(|id| id.rsplit_once('/'))
                        .is_some_and(|(owner, _)| owner == scope),
                    _ => false,
                },
            )
            .map_err(Refusal::trust)?
        {
            let (action, subject) = if row[0] == "scope-rebind" {
                ("scope-rebind", &row[5][0])
            } else {
                ("release", &row[12][0])
            };
            let event = watched_event(index, action, &row, subject, &expected)?;
            if opts.retire_unexpected && action == "release" && event["unexpected"] == true {
                let root = row[4]
                    .as_str()
                    .and_then(decode_lower_32)
                    .map(Root)
                    .ok_or_else(|| Refusal::trust("invalid release root"))?;
                if replay
                    .state(root)
                    .is_none_or(|status| status.disposition == Disposition::Active)
                {
                    let release = known_roots.get(&root).ok_or_else(|| {
                        Refusal::trust("watch release is missing from scope history")
                    })?;
                    stray.push(format!("{}@{}", release.id().name, release.version()));
                }
            }
            events.push(event);
        }
        for (index, row) in client
            .log_entries(status_head, Log::Status, after_status, |row| {
                row[1]
                    .as_str()
                    .and_then(decode_lower_32)
                    .is_some_and(|root| known_roots.contains_key(&Root(root)))
            })
            .map_err(Refusal::trust)?
        {
            let action = row[0]
                .as_str()
                .ok_or_else(|| Refusal::trust("invalid status action"))?;
            let subject = &row
                .as_array()
                .and_then(|row| row.last())
                .ok_or_else(|| Refusal::trust("missing status signer"))?[0];
            events.push(watched_event(index, action, &row, subject, &expected)?);
        }
        let mut retirements = Vec::new();
        for operand in stray {
            let flags = AdminOptions {
                dry_run: opts.dry_run,
                key: opts.key.clone(),
                agent_key: opts.agent_key.clone(),
                reason: Some("security".into()),
                message: Some("unexpected registry signer".into()),
                ..AdminOptions::default()
            };
            let retired = status::run("retire", Some(&operand), flags)
                .map_err(|error| error.field("retirements", json!(retirements)))?;
            retirements.push(retired.result);
        }
        if lock.is_some() {
            let next = Cursor {
                release: release_head.note().to_vec(),
                status: status_head.note().to_vec(),
            };
            save(&state, &path, &next)?;
        }
        rows.push(
            json!({"scope": scope, "origin": origin, "events": events, "retirements": retirements}),
        );
    }
    let human = rows.iter().map(Value::to_string).collect();
    Ok(Outcome::new(
        json!({"verb": "watch", "origin": origins, "scopes": rows, "dry_run": opts.dry_run}),
        warnings,
        human,
    )
    .dry_run(opts.dry_run))
}

fn watched_event(
    index: u64,
    action: &str,
    row: &Value,
    subject: &Value,
    expected: &BTreeSet<String>,
) -> Result<Value> {
    if !hirsel_pkg_registry::registry_verify::valid_subject(subject) {
        return Err(Refusal::trust("invalid signer in verified log entry"));
    }
    let signer = rebind::fingerprint(subject);
    let fields = if action == "release" {
        json!({"identity": row[1], "version": row[2], "root": row[4]})
    } else if action == "scope-rebind" {
        json!({"scope": row[1], "old_generation": row[2]})
    } else {
        json!({"root": row[1]})
    };
    Ok(
        json!({"action": action, "leaf": index.to_string(), "signer": signer, "unexpected": !expected.contains(&signer), "fields": fields}),
    )
}

fn lock(path: &std::path::Path) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options()
        .mode(0o600)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(Refusal::internal)?;
    if !file.metadata().map_err(Refusal::internal)?.is_file() {
        return Err(Refusal::usage(
            "the watch cursor lock must be a regular file",
        ));
    }
    file.lock().map_err(Refusal::internal)?;
    Ok(file)
}

fn save(directory: &Path, path: &Path, cursor: &Cursor) -> Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(Refusal::internal)?;
    let bytes = serde_json::to_vec(cursor).map_err(Refusal::internal)?;
    staged
        .write_all(&bytes)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(Refusal::internal)?;
    let (_, staged) = staged.into_parts();
    hirsel_durable_publish::durable_publish(&staged, path).map_err(Refusal::internal)?;
    staged
        .keep()
        .map(drop)
        .map_err(|e| Refusal::internal(e.error))
}
