//! Backup custody record, anchor, ledger, and sealed backup helper orchestration
//! (STORE-SPEC §15.1, §15.3, §15.4, §15.6; launch.md "Backup custody keys").
use super::{
    finite::{Failure, RefusalCode},
    store_process::{self, SecretPipe},
};
use crate::sealed_store::{STORE_BACKUP_OPENER_PUBLIC_LEN, Vault};
use hirsel_core_ids::hex;
use hirsel_envelope::{
    ContractMode, DiagnosticKind, Effect, Envelope, ExitClass, Outcome, RetryPolicy,
};
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

type Error = Box<dyn std::error::Error>;

const MAX_SCOPE_ID_BYTES: usize = 255;
const MAX_RECIPIENTS: usize = 64;
const ZERO_DIGEST: &str = "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustodyRecord {
    pub schema_version: u32,
    pub deployment: String,
    pub tenant: String,
    pub signer: String,
    pub epoch: u64,
    pub recipients: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnchorRecord {
    pub store: String,
    pub sequence: u64,
    pub epoch: u64,
    pub manifest: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ManifestSummary {
    pub store: String,
    pub head: String,
    pub sequence: String,
    pub epoch: String,
    pub manifest: String,
    pub previous: String,
    pub pointer: String,
}

#[derive(Debug)]
pub(crate) struct ToolFailure {
    pub exit_code: i32,
    pub stderr: String,
}

impl ToolFailure {
    pub(crate) fn into_pitr_failure(self, object_store: bool) -> Failure {
        let detail = self.stderr.trim();
        match self.exit_code {
            2 => Failure::input(
                if object_store {
                    "object store"
                } else {
                    "target"
                },
                detail,
            ),
            75 | 103 if object_store => {
                Failure::blocked(RefusalCode::ObjectStoreUnavailable, detail)
            }
            75 => Failure::blocked(RefusalCode::Held, detail),
            _ => Failure::authority(crate::operator::Class::Store, detail.to_owned()),
        }
    }
}

fn backup_dir(custody: &Path) -> PathBuf {
    custody.join("backup")
}

fn custody_record_path(custody: &Path) -> PathBuf {
    backup_dir(custody).join("custody.json")
}

fn anchors_dir(custody: &Path) -> PathBuf {
    backup_dir(custody).join("anchors")
}

fn anchor_lock_path(custody: &Path) -> PathBuf {
    backup_dir(custody).join("anchors.lock")
}

fn anchor_path(custody: &Path, store_id: &str) -> PathBuf {
    anchors_dir(custody).join(format!("{store_id}.json"))
}

fn ledger_dir(custody: &Path) -> PathBuf {
    backup_dir(custody).join("ledger")
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    }
    Ok(())
}

fn open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
}

fn lock_custody(custody: &Path) -> io::Result<File> {
    ensure_private_dir(&backup_dir(custody))?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(anchor_lock_path(custody))?;
    flock(&lock, FlockOperation::LockExclusive)?;
    Ok(lock)
}

fn durable_write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    ensure_private_dir(parent)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".custody-")
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(parent)?;
    serde_json::to_writer(&mut staged, value)?;
    staged.write_all(b"\n")?;
    hirsel_host_tools::durable_publish(&staged.into_temp_path(), path)
}

pub(crate) fn read_custody_record(custody: &Path) -> io::Result<CustodyRecord> {
    let bytes = fs::read(custody_record_path(custody))?;
    let record: CustodyRecord = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if record.schema_version != 1
        || record.deployment.is_empty()
        || record.deployment.len() > MAX_SCOPE_ID_BYTES
        || record.tenant.is_empty()
        || record.tenant.len() > MAX_SCOPE_ID_BYTES
        || record.epoch == 0
        || !hex::decode(&record.signer).is_some_and(|b| b.len() == 32)
        || record.recipients.is_empty()
        || record.recipients.len() > MAX_RECIPIENTS
        || record
            .recipients
            .iter()
            .any(|r| !hex::decode(r).is_some_and(|b| b.len() == STORE_BACKUP_OPENER_PUBLIC_LEN))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid backup custody record",
        ));
    }
    Ok(record)
}

fn read_anchor(custody: &Path, store_id: &str) -> io::Result<Option<AnchorRecord>> {
    if !is_hex_len(store_id, 32) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid store identity",
        ));
    }
    match fs::read(anchor_path(custody, store_id)) {
        Ok(bytes) => {
            let anchor: AnchorRecord = serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if anchor.store != store_id
                || anchor.sequence == 0
                || anchor.epoch == 0
                || !is_hex_len(&anchor.manifest, 96)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid backup anchor record",
                ));
            }
            Ok(Some(anchor))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn is_hex_len(text: &str, chars: usize) -> bool {
    text.len() == chars
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn valid_pointer(pointer: &str) -> bool {
    let Some((seq, digest)) = pointer.split_once(':') else {
        return false;
    };
    !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && seq.parse::<u64>().is_ok_and(|n| n > 0)
        && is_hex_len(digest, 96)
}

fn validate_extra_recipients(extra: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(extra.len());
    for raw in extra {
        let lower = raw.trim().to_ascii_lowercase();
        let Some(bytes) = hex::decode(&lower) else {
            return Err("recipient must be hexadecimal".into());
        };
        if bytes.len() != STORE_BACKUP_OPENER_PUBLIC_LEN {
            return Err(format!(
                "recipient must be {STORE_BACKUP_OPENER_PUBLIC_LEN} bytes ({} hex characters)",
                STORE_BACKUP_OPENER_PUBLIC_LEN * 2
            ));
        }
        out.push(lower);
    }
    if 1 + out.len() > MAX_RECIPIENTS {
        return Err(format!("at most {MAX_RECIPIENTS} recipients are permitted"));
    }
    Ok(out)
}

fn custody_refusal(
    command: &'static str,
    json_out: bool,
    field: Option<&str>,
    message: impl Into<String>,
) -> i32 {
    let message = message.into();
    let (code, class, kind) = if field.is_some() {
        (
            RefusalCode::InvalidInput,
            ExitClass::Invalid,
            DiagnosticKind::Input,
        )
    } else {
        (
            RefusalCode::Conflict,
            ExitClass::Negative,
            DiagnosticKind::Refusal,
        )
    };
    if !json_out {
        eprintln!("hirsel store: {message}");
        return class.code();
    }
    let mut envelope: Envelope = Envelope::ok(command, ContractMode::Execute, None);
    envelope.fail_simple(
        code,
        class,
        kind,
        message,
        RetryPolicy::None,
        field.map(str::to_owned),
    );
    hirsel_cli_args::render::emit_json(&mut envelope)
}

fn custody_written(command: &'static str, result: serde_json::Value) -> i32 {
    let mut envelope = Envelope::ok(command, ContractMode::Execute, Some(result));
    envelope.outcome = Outcome::new("Written", Effect::Committed);
    hirsel_cli_args::render::emit_json(&mut envelope)
}

pub(crate) fn custody_init(
    custody: &Path,
    deployment: &str,
    tenant: &str,
    extra_recipients: &[String],
    json_out: bool,
) -> Result<i32, Error> {
    const COMMAND: &str = "store custody-init";
    let refuse = |field, message| custody_refusal(COMMAND, json_out, field, message);
    for (field, value) in [("deployment", deployment), ("tenant", tenant)] {
        if value.is_empty() || value.len() > MAX_SCOPE_ID_BYTES {
            return Ok(refuse(
                Some(field),
                format!("--{field} must be 1..={MAX_SCOPE_ID_BYTES} bytes"),
            ));
        }
    }
    let extras = match validate_extra_recipients(extra_recipients) {
        Ok(list) => list,
        Err(why) => return Ok(refuse(Some("recipient"), why)),
    };
    let _lock = lock_custody(custody)?;
    if custody_record_path(custody).try_exists()? {
        return Ok(refuse(None, "refused: Exists".into()));
    }
    ensure_private_dir(&anchors_dir(custody))?;
    ensure_private_dir(&ledger_dir(custody))?;
    let vault = Vault::at(custody);
    let signer_bytes = vault.make_store_backup_checkpoint()?;
    let opener_pub = vault.make_store_backup_opener(1)?;
    let signer = hex::encode(&signer_bytes);
    let primary_recipient = hex::encode(&opener_pub);
    let mut recipients = vec![primary_recipient.clone()];
    for r in extras {
        if !recipients.contains(&r) {
            recipients.push(r);
        }
    }
    let record = CustodyRecord {
        schema_version: 1,
        deployment: deployment.to_owned(),
        tenant: tenant.to_owned(),
        signer: signer.clone(),
        epoch: 1,
        recipients,
    };
    durable_write_json(&custody_record_path(custody), &record)?;
    if json_out {
        return Ok(custody_written(
            COMMAND,
            json!({
                "custody": custody,
                "deployment": record.deployment,
                "tenant": record.tenant,
                "signer": record.signer,
                "epoch": record.epoch,
                "recipient": primary_recipient,
                "recipients": record.recipients,
            }),
        ));
    } else {
        println!(
            "custody {} signer {} epoch {} recipient {}",
            custody.display(),
            signer,
            record.epoch,
            primary_recipient
        );
    }
    Ok(0)
}

pub(crate) fn custody_recipient(
    custody: &Path,
    requested_epoch: Option<u64>,
    extra_recipients: &[String],
    json_out: bool,
) -> Result<i32, Error> {
    const COMMAND: &str = "store custody-recipient";
    let extras = match validate_extra_recipients(extra_recipients) {
        Ok(list) => list,
        Err(why) => return Ok(custody_refusal(COMMAND, json_out, Some("recipient"), why)),
    };
    let _lock = lock_custody(custody)?;
    let mut record = read_custody_record(custody)?;
    let next_epoch = match requested_epoch {
        Some(epoch) if epoch > record.epoch => epoch,
        Some(_) => {
            return Ok(custody_refusal(
                COMMAND,
                json_out,
                None,
                "refused: Backup(Epoch)",
            ));
        }
        None => record
            .epoch
            .checked_add(1)
            .ok_or("backup custody epoch overflow")?,
    };
    let vault = Vault::at(custody);
    let opener_pub = vault.make_store_backup_opener(next_epoch)?;
    let primary_recipient = hex::encode(&opener_pub);
    let mut recipients = vec![primary_recipient.clone()];
    for r in extras {
        if !recipients.contains(&r) {
            recipients.push(r);
        }
    }
    record.epoch = next_epoch;
    record.recipients = recipients;
    durable_write_json(&custody_record_path(custody), &record)?;
    if json_out {
        return Ok(custody_written(
            COMMAND,
            json!({
                "custody": custody,
                "signer": record.signer,
                "epoch": record.epoch,
                "recipient": primary_recipient,
                "recipients": record.recipients,
            }),
        ));
    } else {
        println!(
            "custody {} epoch {} recipient {}",
            custody.display(),
            record.epoch,
            primary_recipient
        );
    }
    Ok(0)
}

fn spawn_keyed(
    mut cmd: Command,
    pipe: Option<SecretPipe>,
    stdin_payload: &[u8],
) -> io::Result<Output> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    drop(cmd);
    if let Some(pipe) = pipe {
        // Ignore BrokenPipe so the child's own refusal stderr is returned cleanly.
        match pipe.deliver() {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
            Err(e) => return Err(e),
        }
    }
    if let Some(mut stdin) = child.stdin.take() {
        match stdin.write_all(stdin_payload) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
            Err(e) => return Err(e),
        }
    }
    child.wait_with_output()
}

pub(crate) fn read_backup_manifest(
    source: &File,
    record: &CustodyRecord,
) -> Result<ManifestSummary, ToolFailure> {
    let mut cmd =
        store_process::command("store_tool", source, source).map_err(|e| ToolFailure {
            exit_code: 75,
            stderr: e.to_string(),
        })?;
    let output = cmd
        .arg("read-backup-manifest")
        .arg(&record.signer)
        .arg(hex::encode(record.deployment.as_bytes()))
        .arg(hex::encode(record.tenant.as_bytes()))
        .output()
        .map_err(|e| ToolFailure {
            exit_code: 1,
            stderr: format!("hirsel store: refused: Io: {e}"),
        })?;
    if !output.status.success() {
        return Err(ToolFailure {
            exit_code: output.status.code().unwrap_or(1),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    serde_json::from_slice(&output.stdout).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Backup(Damaged): {e}"),
    })
}

fn check_anchor_step(
    current: Option<&AnchorRecord>,
    m: &ManifestSummary,
) -> Result<(AnchorRecord, bool), &'static str> {
    let seq: u64 = m.sequence.parse().map_err(|_| "Backup(Damaged)")?;
    let epoch: u64 = m.epoch.parse().map_err(|_| "Backup(Damaged)")?;
    match current {
        Some(anchor) => {
            if anchor.store == m.store && anchor.sequence == seq && anchor.manifest == m.manifest {
                return Ok((anchor.clone(), false));
            }
            if anchor.store != m.store
                || m.previous != anchor.manifest
                || seq <= anchor.sequence
                || seq - anchor.sequence != 1
            {
                return Err("Backup(Moved)");
            }
            if epoch < anchor.epoch {
                return Err("Backup(Epoch)");
            }
            Ok((
                AnchorRecord {
                    store: m.store.clone(),
                    sequence: seq,
                    epoch,
                    manifest: m.manifest.clone(),
                },
                true,
            ))
        }
        None => {
            if seq != 1 || m.previous != ZERO_DIGEST {
                return Err("Backup(Moved)");
            }
            Ok((
                AnchorRecord {
                    store: m.store.clone(),
                    sequence: seq,
                    epoch,
                    manifest: m.manifest.clone(),
                },
                true,
            ))
        }
    }
}

/// STORE-SPEC §15.4 "A repeated backup": when `target` is non-empty and its `BACKUP`
/// passes V1 under `custody`, repeat only the anchor step; otherwise refuse `Exists`.
pub(crate) fn repeat_backup(target: &File, custody: &Path) -> Result<i32, Error> {
    let record = match read_custody_record(custody) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("hirsel store: custody {}: {e}", custody.display());
            return Ok(1);
        }
    };
    let Ok(summary) = read_backup_manifest(target, &record) else {
        eprintln!("hirsel store: refused: Exists");
        return Ok(1);
    };
    let _lock = lock_custody(custody)?;
    let current = read_anchor(custody, &summary.store)?;
    match check_anchor_step(current.as_ref(), &summary) {
        Ok((next, changed)) => {
            if changed {
                durable_write_json(&anchor_path(custody, &summary.store), &next)?;
            }
            println!(
                "backup {} head {} pointer {}",
                summary.store, summary.head, summary.pointer
            );
            Ok(0)
        }
        Err(refusal) => {
            eprintln!("hirsel store: refused: {refusal}");
            Ok(1)
        }
    }
}

/// Seals a complete capture (`capture`) into empty `target` under `custody`, advances the
/// custody anchor for `store_id`, and prints `backup <id> head <H> pointer <seq>:<digest>`.
pub(crate) fn seal_capture(
    capture: &File,
    target: &File,
    store_id: &str,
    custody: &Path,
) -> Result<i32, Error> {
    let _lock = lock_custody(custody)?;
    let record = match read_custody_record(custody) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("hirsel store: custody {}: {e}", custody.display());
            return Ok(1);
        }
    };
    let current = read_anchor(custody, store_id)?;
    let (cmd, pipe) = match store_process::store_seal_command(capture, target, custody, false) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("hirsel store: custody {}: {e}", custody.display());
            return Ok(1);
        }
    };
    let mut stdin_buf = String::new();
    stdin_buf.push_str(&hex::encode(record.deployment.as_bytes()));
    stdin_buf.push('\n');
    stdin_buf.push_str(&hex::encode(record.tenant.as_bytes()));
    stdin_buf.push('\n');
    stdin_buf.push_str(&record.signer);
    stdin_buf.push('\n');
    stdin_buf.push_str(&record.epoch.to_string());
    stdin_buf.push('\n');
    if let Some(anchor) = &current {
        stdin_buf.push_str(&format!(
            "{}:{}:{}:{}\n",
            anchor.store, anchor.sequence, anchor.epoch, anchor.manifest
        ));
    } else {
        stdin_buf.push_str("none\n");
    }
    stdin_buf.push_str(&record.recipients.len().to_string());
    stdin_buf.push('\n');
    for r in &record.recipients {
        stdin_buf.push_str(r);
        stdin_buf.push('\n');
    }
    let output = spawn_keyed(cmd, pipe, stdin_buf.as_bytes())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            eprint!("{stderr}");
        }
        return Ok(output.status.code().unwrap_or(1));
    }
    let summary: ManifestSummary = serde_json::from_slice(&output.stdout)?;
    match check_anchor_step(current.as_ref(), &summary) {
        Ok((next, changed)) => {
            if changed {
                durable_write_json(&anchor_path(custody, &summary.store), &next)?;
            }
            println!(
                "backup {} head {} pointer {}",
                summary.store, summary.head, summary.pointer
            );
            Ok(0)
        }
        Err(refusal) => {
            eprintln!("hirsel store: refused: {refusal}");
            Ok(1)
        }
    }
}

pub(crate) struct ResolvedOpen {
    pub record: CustodyRecord,
    pub expect_pointer: String,
    pub epoch: u64,
}

pub(crate) fn resolve_open(
    source: &File,
    custody: &Path,
    explicit_pointer: Option<&str>,
) -> Result<ResolvedOpen, ToolFailure> {
    if let Some(ptr) = explicit_pointer
        && !valid_pointer(ptr)
    {
        return Err(ToolFailure {
            exit_code: 2,
            stderr: "expected --pointer SEQUENCE:DIGEST".into(),
        });
    }
    let record = read_custody_record(custody).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: custody {}: {e}", custody.display()),
    })?;
    let summary = read_backup_manifest(source, &record)?;
    let expect_pointer = match explicit_pointer {
        Some(ptr) => {
            if ptr != summary.pointer {
                return Err(ToolFailure {
                    exit_code: 1,
                    stderr: "hirsel store: refused: Backup(Stale)\n".into(),
                });
            }
            ptr.to_owned()
        }
        None => {
            let anchor = read_anchor(custody, &summary.store)
                .map_err(|e| ToolFailure {
                    exit_code: 1,
                    stderr: format!("hirsel store: custody {}: {e}", custody.display()),
                })?
                .ok_or_else(|| ToolFailure {
                    exit_code: 1,
                    stderr: "hirsel store: refused: Backup(Stale)\n".into(),
                })?;
            let anchored = format!("{}:{}", anchor.sequence, anchor.manifest);
            if anchored != summary.pointer {
                return Err(ToolFailure {
                    exit_code: 1,
                    stderr: "hirsel store: refused: Backup(Stale)\n".into(),
                });
            }
            anchored
        }
    };
    let epoch: u64 = summary.epoch.parse().map_err(|_| ToolFailure {
        exit_code: 1,
        stderr: "hirsel store: refused: Backup(Damaged)\n".into(),
    })?;
    Ok(ResolvedOpen {
        record,
        expect_pointer,
        epoch,
    })
}

fn open_stdin_payload(resolved: &ResolvedOpen) -> String {
    format!(
        "{}\n{}\n{}\n{}\n",
        hex::encode(resolved.record.deployment.as_bytes()),
        hex::encode(resolved.record.tenant.as_bytes()),
        resolved.record.signer,
        resolved.expect_pointer,
    )
}

pub(crate) fn run_store_open(
    source: &File,
    destination: &File,
    custody: &Path,
    explicit_pointer: Option<&str>,
    verb: &str,
    args: &[String],
) -> Result<Vec<u8>, ToolFailure> {
    let resolved = resolve_open(source, custody, explicit_pointer)?;
    let ledger_path = ledger_dir(custody);
    ensure_private_dir(&ledger_path).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Io: {e}"),
    })?;
    let ledger = open_dir(&ledger_path).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Io: {e}"),
    })?;
    let staging_tmp = tempfile::tempdir().map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Io: {e}"),
    })?;
    let staging = open_dir(staging_tmp.path()).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Io: {e}"),
    })?;
    let (mut cmd, pipe) = store_process::store_open_command(
        source,
        destination,
        &ledger,
        &staging,
        custody,
        resolved.epoch,
        false,
    )
    .map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: custody {}: {e}", custody.display()),
    })?;
    cmd.arg(verb).args(args);
    let payload = open_stdin_payload(&resolved);
    let output = spawn_keyed(cmd, pipe, payload.as_bytes()).map_err(|e| ToolFailure {
        exit_code: 1,
        stderr: format!("hirsel store: refused: Io: {e}"),
    })?;
    drop((ledger, staging, staging_tmp));
    if !output.status.success() {
        return Err(ToolFailure {
            exit_code: output.status.code().unwrap_or(1),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(output.stdout)
}

pub(crate) fn run_bucket_open(
    source: &File,
    work: &File,
    custody: &Path,
    explicit_pointer: Option<&str>,
    configure: impl FnOnce(&mut Command) -> Result<(), Failure>,
    verb: &str,
    args: &[String],
) -> Result<Vec<u8>, Failure> {
    let resolved =
        resolve_open(source, custody, explicit_pointer).map_err(|e| e.into_pitr_failure(true))?;
    let ledger_path = ledger_dir(custody);
    ensure_private_dir(&ledger_path).map_err(Failure::io)?;
    let ledger = open_dir(&ledger_path).map_err(Failure::io)?;
    let staging_tmp = tempfile::tempdir().map_err(Failure::io)?;
    let staging = open_dir(staging_tmp.path()).map_err(Failure::io)?;
    let (mut cmd, pipe) = store_process::bucket_open_command(
        source,
        work,
        &ledger,
        &staging,
        custody,
        resolved.epoch,
        false,
    )
    .map_err(|e| Failure::authority(crate::operator::Class::Store, e.to_string()))?;
    configure(&mut cmd)?;
    cmd.arg(verb).args(args);
    let payload = open_stdin_payload(&resolved);
    let output = spawn_keyed(cmd, pipe, payload.as_bytes()).map_err(Failure::io)?;
    drop((ledger, staging, staging_tmp));
    if !output.status.success() {
        let failure = ToolFailure {
            exit_code: output.status.code().unwrap_or(1),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        };
        return Err(failure.into_pitr_failure(true));
    }
    Ok(output.stdout)
}
