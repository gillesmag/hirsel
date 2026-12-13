use super::{
    finite::{Envelope, Failure},
    pitr_decision::StorePlan,
    store_custody, store_process,
};
use crate::{host::wsl_storage, operator::Ask};
use hirsel_cli_args::{Request, StoreOption as O};
use hirsel_core_ids::hex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum RestoreInput {
    Backup {
        source: PathBuf,
        source_id: DirectoryId,
        custody: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pointer: Option<String>,
    },
    Place {
        place_source: super::bucket::PlaceSourceProfile,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct RestorePlan {
    #[serde(flatten)]
    input: RestoreInput,
    destination: PathBuf,
    destination_parent: DirectoryId,
    existing_destination: Option<DirectoryId>,
    pub(super) attempt: String,
    point: Point,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct DirectoryId {
    device: String,
    inode: String,
}
impl DirectoryId {
    pub(super) fn read(dir: &File) -> Result<Self, Failure> {
        let m = dir.metadata().map_err(Failure::io)?;
        Ok(Self {
            device: m.dev().to_string(),
            inode: m.ino().to_string(),
        })
    }
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Point {
    pub parent: String,
    pub boundary: String,
    pub branch: String,
    pub version: String,
    pub at_ms: String,
    pub main_version: String,
    pub main_at_ms: String,
    pub base: String,
    pub unit: String,
    pub frame_end: String,
    pub activation: String,
    pub release_binding: String,
    #[serde(deserialize_with = "generation_hex")]
    pub generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child: Option<String>,
}

fn generation_hex<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let text = String::deserialize(input)?;
    if hex::decode(&text).is_some_and(|bytes| bytes.len() == 32) {
        Ok(text)
    } else {
        Err(serde::de::Error::custom(
            "expected a 32-byte generation digest",
        ))
    }
}

fn directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

pub(super) fn source_dir(path: &Path) -> Result<File, Failure> {
    directory(path).map_err(Failure::io)
}
pub fn selector(text: &str) -> Result<Vec<String>, Failure> {
    fn invalid() -> Failure {
        Failure::input(
            "target",
            "expected latest, version:BRANCH,V, at:BRANCH,MS or boundary:TOKEN",
        )
    }
    if text == "latest" {
        return Ok(vec![text.into()]);
    }
    let (kind, value) = text.split_once(':').ok_or_else(invalid)?;
    if kind == "boundary" && !value.is_empty() && hex::decode(value).is_some() {
        return Ok(vec![kind.into(), value.into()]);
    }
    let (branch, number) = value.split_once(',').ok_or_else(invalid)?;
    let branch = if branch == "main" {
        0
    } else {
        branch.parse::<u32>().map_err(|_| invalid())?
    };
    if !matches!(kind, "at" | "version") {
        return Err(invalid());
    }
    let n: u64 = match number.parse() {
        Ok(n) => n,
        Err(_) if kind == "at" => instant_ms(number).ok_or_else(invalid)?,
        Err(_) => return Err(invalid()),
    };
    Ok(vec![kind.into(), branch.to_string(), n.to_string()])
}

fn instant_ms(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let digits = |from: usize, to: usize| -> Option<i64> {
        let field = b.get(from..to)?;
        field.iter().all(u8::is_ascii_digit).then(|| {
            field
                .iter()
                .fold(0i64, |n, digit| n * 10 + i64::from(digit - b'0'))
        })
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (hour, minute, second) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    let mut rest = &b[19..];
    let mut millis = 0i64;
    if let [b'.', tail @ ..] = rest {
        let shown = tail.iter().take_while(|d| d.is_ascii_digit()).count();
        if !(1..=3).contains(&shown) {
            return None;
        }
        for place in 0..3 {
            let digit = if place < shown { tail[place] - b'0' } else { 0 };
            millis = millis * 10 + i64::from(digit);
        }
        rest = &tail[shown..];
    }
    let offset_minutes = match rest {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let at = b.len() - 5;
            let (hours, minutes) = (digits(at, at + 2)?, digits(at + 3, at + 5)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let ahead = hours * 60 + minutes;
            if *sign == b'+' { ahead } else { -ahead }
        }
        _ => return None,
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(leap),
        _ => return None,
    };
    if day < 1 || day > month_days || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days since 1970-01-01 in the proleptic Gregorian calendar, counted in 400-year eras
    // from 0000-03-01 so the leap day falls at the end of a year.
    let shifted = year - i64::from(month <= 2);
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    u64::try_from(seconds * 1_000 + millis).ok()
}

fn invoke(from: &File, to: &File, verb: &str, args: &[String]) -> Result<Vec<u8>, Failure> {
    let output = store_process::command("store_tool", from, to)
        .map_err(|e| Failure::blocked(hirsel_cli_output::RefusalCode::Unavailable, &e.to_string()))?
        .arg(verb)
        .args(args)
        .output()
        .map_err(Failure::io)?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(match output.status.code() {
            Some(2) => Failure::input("target", detail),
            Some(75) => Failure::blocked(hirsel_cli_output::RefusalCode::Held, &detail),
            _ => Failure::authority(crate::operator::Class::Store, detail.into_owned()),
        });
    }
    Ok(output.stdout)
}

fn plan_at(
    source: &File,
    custody: &Path,
    pointer: Option<&str>,
    args: &[String],
) -> Result<Point, Failure> {
    let scratch = tempfile::tempdir().map_err(Failure::io)?;
    let dir = directory(scratch.path()).map_err(Failure::io)?;
    let bytes = store_custody::run_store_open(source, &dir, custody, pointer, "plan-backup", args)
        .map_err(|e| e.into_pitr_failure(false))?;
    serde_json::from_slice(&bytes).map_err(Failure::damaged)
}

fn resolved(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(_) => path.canonicalize(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or(e)?;
            Ok(resolved(parent)?.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?))
        }
        Err(e) => Err(e),
    }
}
pub fn check_evidence_paths(
    source: &Path,
    destination: &Path,
    operations: &Path,
) -> Result<(), Failure> {
    let storage = resolved(operations).map_err(Failure::io)?;
    let temp = std::env::temp_dir().canonicalize().map_err(Failure::io)?;
    for store in [source, destination] {
        if storage.starts_with(store) || store.starts_with(&storage) || temp.starts_with(store) {
            return Err(Failure::input(
                "to",
                "operation evidence and temporary files must lie outside both stores",
            ));
        }
    }
    Ok(())
}
pub(super) fn attempt() -> Result<String, Failure> {
    let mut nonce = [0; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut nonce))
        .map_err(Failure::io)?;
    Ok(hex::encode(&nonce))
}
fn plan(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let (mut src, mut dst, mut selected, mut explicit) = (None, None, None, false);
    let (mut context, mut custody, mut pointer) = (None, None, None);
    for o in req.options {
        match o {
            O::RestoreFrom(v) => src = Some(v),
            O::RestoreTo(v) => dst = Some(v),
            O::RestoreTarget(v) => selected = Some(v),
            O::StoreCustody(v) => custody = Some(PathBuf::from(v)),
            O::StorePointer(v) => pointer = Some(v),
            O::Context(v) => context = Some(v),
            O::Plan => explicit = true,
            O::Json => (),
            _ => return Err(Failure::input("arguments", "duplicate or unrelated option")),
        }
    }
    let input = src.ok_or_else(|| Failure::input("from", "required"))?;
    let dest = dst.ok_or_else(|| Failure::input("to", "required"))?;
    let target = selected.ok_or_else(|| Failure::input("target", "required"))?;
    if let Some(context) = context {
        if custody.is_some() {
            return Err(Failure::input(
                "custody",
                "--custody cannot be combined with --context; the host uses its state directory",
            ));
        }
        if pointer.is_some() {
            return Err(Failure::input(
                "pointer",
                "--pointer is only supported for local restore",
            ));
        }
        env.contract = if explicit {
            hirsel_cli_output::ContractMode::Plan
        } else {
            hirsel_cli_output::ContractMode::Submit
        };
        let id = hex::decode(&attempt()?).expect("generated restore request ID");
        super::pitr_decision::host_exchange(
            &context,
            &Ask::RestorePlan(id, input, target, dest),
            None,
            env,
        )?;
        if !explicit {
            env.fail(Failure::decision_required(
                "store restore awaits operator decision",
            ));
            env.outcome.kind = "AwaitDecision".into();
        }
        return Ok(());
    }
    let operations = super::pitr_decision::operations_dir()?;
    let plan = plan_paths(
        &input,
        &dest,
        &target,
        custody.as_deref(),
        pointer.as_deref(),
        &operations,
        attempt()?,
    )?;
    save_plan(plan, explicit, env)
}

fn plan_place_dir(
    place: &super::bucket::PlaceSourceProfile,
    args: &[String],
) -> Result<Point, Failure> {
    let scratch = tempfile::tempdir().map_err(Failure::io)?;
    let dir = directory(scratch.path()).map_err(Failure::io)?;
    serde_json::from_slice(&place.run_directory(&dir, "plan-place", args)?)
        .map_err(Failure::damaged)
}

pub fn plan_paths(
    input: &str,
    dest: &str,
    target: &str,
    custody: Option<&Path>,
    pointer: Option<&str>,
    operations: &Path,
    attempt: String,
) -> Result<StorePlan, Failure> {
    let args = selector(target)?;
    if let Some(place_path) = input.strip_prefix('@') {
        let place_path = std::path::absolute(place_path).map_err(Failure::io)?;
        let place = super::bucket::PlaceSourceProfile::read(&place_path)?;
        if let Some(profile) = dest.strip_prefix('@') {
            let profile = std::path::absolute(profile).map_err(Failure::io)?;
            check_evidence_paths(&place_path, &profile, operations)?;
            let plan = super::bucket::plan_place(place, &profile, &args, attempt)?;
            return Ok(StorePlan::Bucket(plan));
        }
        let destination = PathBuf::from(dest);
        let name = destination
            .file_name()
            .ok_or_else(|| Failure::input("to", "expected a child directory"))?;
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map_err(Failure::io)?;
        let destination = parent.join(name);
        check_evidence_paths(&place_path, &destination, operations)?;
        let par = directory(&parent).map_err(Failure::io)?;
        let existing_destination = match directory(&destination) {
            Ok(d) => {
                if fs::read_dir(&destination)
                    .map_err(Failure::io)?
                    .next()
                    .is_some()
                {
                    return Err(Failure::input("to", "expected an empty destination"));
                }
                Some(DirectoryId::read(&d)?)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(Failure::io(e)),
        };
        let point = plan_place_dir(&place, &args)?;
        return Ok(StorePlan::Restore(RestorePlan {
            input: RestoreInput::Place {
                place_source: place,
            },
            destination,
            destination_parent: DirectoryId::read(&par)?,
            existing_destination,
            attempt,
            point,
        }));
    }
    let custody_path = custody
        .ok_or_else(|| Failure::input("custody", "required for backup restore"))?
        .canonicalize()
        .map_err(Failure::io)?;
    let pointer = pointer.map(str::to_owned);
    if let Some(ptr) = pointer.as_deref()
        && !store_custody::valid_pointer(ptr)
    {
        return Err(Failure::input("pointer", "expected SEQUENCE:DIGEST"));
    }
    let source = fs::canonicalize(input).map_err(Failure::io)?;
    if let Some(profile) = dest.strip_prefix('@') {
        let profile = std::path::absolute(profile).map_err(Failure::io)?;
        check_evidence_paths(&source, &profile, operations)?;
        let plan = super::bucket::plan(&source, custody_path, pointer, &profile, &args, attempt)?;
        return Ok(StorePlan::Bucket(plan));
    }
    let destination = PathBuf::from(dest);
    let name = destination
        .file_name()
        .ok_or_else(|| Failure::input("to", "expected a child directory"))?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(Failure::io)?;
    let destination = parent.join(name);
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err(Failure::input("to", "source and destination overlap"));
    }
    check_evidence_paths(&source, &destination, operations)?;
    let from = source_dir(&source)?;
    let par = directory(&parent).map_err(Failure::io)?;
    let existing_destination = match directory(&destination) {
        Ok(d) => {
            if fs::read_dir(&destination)
                .map_err(Failure::io)?
                .next()
                .is_some()
            {
                return Err(Failure::input("to", "expected an empty destination"));
            }
            Some(DirectoryId::read(&d)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(Failure::io(e)),
    };
    let point = plan_at(&from, &custody_path, pointer.as_deref(), &args)?;
    Ok(StorePlan::Restore(RestorePlan {
        input: RestoreInput::Backup {
            source,
            source_id: DirectoryId::read(&from)?,
            custody: custody_path,
            pointer,
        },
        destination,
        destination_parent: DirectoryId::read(&par)?,
        existing_destination,
        attempt,
        point,
    }))
}

fn save_plan(plan: StorePlan, explicit: bool, env: &mut Envelope) -> Result<(), Failure> {
    env.contract = if explicit {
        hirsel_cli_output::ContractMode::Plan
    } else {
        hirsel_cli_output::ContractMode::Submit
    };
    super::pitr_decision::save_plan(&plan)?;
    plan.held(env);
    if !explicit {
        env.fail(Failure::decision_required(
            "store restore awaits operator decision",
        ));
        env.outcome.kind = "AwaitDecision".into();
    }
    Ok(())
}

pub fn restore(req: Request<O>) -> i32 {
    let machine = req.options.iter().any(|o| matches!(o, O::Json));
    let mut envelope = Envelope::read("store restore");
    if let Err(f) = plan(req, &mut envelope) {
        envelope.fail(f)
    }
    envelope.render(machine)
}

impl RestorePlan {
    pub(super) fn held(&self, digest: &str, env: &mut Envelope) {
        let id = format!("store/{}", self.attempt);
        let source_val = match &self.input {
            RestoreInput::Backup { source, .. } => json!(source),
            RestoreInput::Place { place_source } => json!(place_source),
        };
        env.set_target(json!({"kind":"directory","destination":self.destination}));
        env.set_operation(json!({"kind":"store","id":id,"request_id":self.attempt}));
        env.set_result(json!({"plan_digest":digest,"source":source_val,"destination":self.destination,"attempt":self.attempt,"point":self.point}));
        env.next = vec![hirsel_cli_output::next_op_decide(
            id,
            Some(digest.to_owned()),
        )];
        env.set_outcome("AwaitDecision", hirsel_cli_output::Effect::None);
    }

    fn dest(&self, create: bool) -> Result<Option<File>, Failure> {
        let par = directory(
            self.destination
                .parent()
                .ok_or_else(|| Failure::damaged("missing parent"))?,
        )
        .map_err(Failure::io)?;
        if self.destination_parent != DirectoryId::read(&par)? {
            return Err(Failure::input("to", "destination parent changed"));
        }
        let name = std::ffi::CString::new(
            self.destination
                .file_name()
                .ok_or_else(|| Failure::input("to", "missing name"))?
                .as_encoded_bytes(),
        )
        .map_err(|_| Failure::input("to", "invalid path"))?;
        use rustix::fs::{Mode, OFlags, mkdirat, openat};
        let open = || {
            openat(
                &par,
                name.as_c_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
        };
        let to = match open() {
            Ok(dir) => File::from(dir),
            Err(rustix::io::Errno::NOENT) if !create => return Ok(None),
            Err(rustix::io::Errno::NOENT) if self.existing_destination.is_none() => {
                wsl_storage::reject_opened(&self.destination, "Store restore target", &par)
                    .map_err(Failure::io)?;
                match mkdirat(&par, name.as_c_str(), Mode::RWXU) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(Failure::io(e.into())),
                }
                File::from(open().map_err(|e| Failure::io(e.into()))?)
            }
            Err(e) => return Err(Failure::io(e.into())),
        };
        let actual = DirectoryId::read(&to)?;
        let same_source = matches!(
            &self.input,
            RestoreInput::Backup { source_id, .. } if *source_id == actual
        );
        if self
            .existing_destination
            .as_ref()
            .is_some_and(|d| *d != actual)
            || same_source
        {
            return Err(Failure::input("to", "destination identity changed"));
        }
        if create {
            wsl_storage::reject_opened(&self.destination, "Store restore target", &to)
                .map_err(Failure::io)?;
            if self.existing_destination.is_none() {
                par.sync_all().map_err(Failure::io)?;
            }
        }
        Ok(Some(to))
    }

    pub(super) fn observe(&self, path: &Path) -> Result<Option<Value>, Failure> {
        let Some(expected) = super::pitr_decision::read::<DirectoryId>(path)? else {
            return Ok(None);
        };
        let to = self
            .dest(false)?
            .ok_or_else(|| Failure::damaged("reserved destination disappeared"))?;
        if DirectoryId::read(&to)? != expected {
            return Err(Failure::damaged("reserved destination was replaced"));
        }
        let mut args = self.point.pinned();
        args.extend([
            self.attempt.clone(),
            self.point.version.clone(),
            self.point.at_ms.clone(),
        ]);
        let bytes = invoke(&to, &to, "observe-restore", &args)?;
        let child = std::str::from_utf8(&bytes)
            .map_err(Failure::damaged)?
            .trim();
        if child == "pending" {
            return Ok(None);
        }
        Ok(Some(self.point.receipt(
            child,
            &self.attempt,
            &self.destination,
        )?))
    }

    pub(super) fn publish(&self, path: &Path) -> Result<Value, Failure> {
        let operations = path
            .parent()
            .ok_or_else(|| Failure::damaged("missing operation directory"))?;
        let mut args = self.point.pinned();
        let bytes = match &self.input {
            RestoreInput::Backup {
                source,
                source_id,
                custody,
                pointer,
            } => {
                let from = source_dir(source)?;
                if *source_id != DirectoryId::read(&from)? {
                    return Err(Failure::input("from", "source directory changed"));
                }
                check_evidence_paths(source, &self.destination, operations)?;
                if plan_at(&from, custody, pointer.as_deref(), &args)? != self.point {
                    return Err(Failure::input(
                        "plan_digest",
                        "selected boundary or release changed",
                    ));
                }
                let to = self
                    .dest(true)?
                    .ok_or_else(|| Failure::damaged("missing destination"))?;
                super::pitr_decision::once(path, &DirectoryId::read(&to)?)?;
                args.push(self.attempt.clone());
                store_custody::run_store_open(
                    &from,
                    &to,
                    custody,
                    pointer.as_deref(),
                    "publish-backup",
                    &args,
                )
                .map_err(|e| e.into_pitr_failure(false))?
            }
            RestoreInput::Place { place_source } => {
                check_evidence_paths(&self.destination, &self.destination, operations)?;
                if plan_place_dir(place_source, &args)? != self.point {
                    return Err(Failure::input(
                        "plan_digest",
                        "selected boundary or release changed",
                    ));
                }
                let to = self
                    .dest(true)?
                    .ok_or_else(|| Failure::damaged("missing destination"))?;
                super::pitr_decision::once(path, &DirectoryId::read(&to)?)?;
                args.push(self.attempt.clone());
                place_source.run_directory(&to, "publish-place", &args)?
            }
        };
        let mut applied: Point = serde_json::from_slice(&bytes).map_err(Failure::damaged)?;
        let child = applied
            .child
            .take()
            .ok_or_else(|| Failure::damaged("missing child identity"))?;
        if applied != self.point {
            return Err(Failure::damaged("published boundary differs from the plan"));
        }
        self.point.receipt(&child, &self.attempt, &self.destination)
    }
}

impl Point {
    pub(super) fn pinned(&self) -> Vec<String> {
        vec![
            "selected".into(),
            self.branch.clone(),
            self.boundary.clone(),
        ]
    }
    pub(super) fn receipt(
        &self,
        child: &str,
        attempt: &str,
        destination: impl Serialize,
    ) -> Result<Value, Failure> {
        if child == self.parent || !hex::decode(child).is_some_and(|v| v.len() == 16) {
            return Err(Failure::damaged("invalid child identity"));
        }
        let mut receipt = serde_json::to_value(self).map_err(Failure::damaged)?;
        receipt["child"] = json!(child);
        receipt["attempt"] = json!(attempt);
        receipt["verification"] = json!("store_graph");
        receipt["publication"] = json!("Published");
        receipt["destination"] = json!(destination);
        Ok(receipt)
    }
}

pub fn offline_retention_refusal(
    group: &str,
    registration: &crate::operator::Registration,
) -> Result<(), Failure> {
    if registration.pitr_days.is_some() {
        return Err(Failure::authority(
            crate::operator::Class::InvalidRetention,
            format!("root `{group}`: pitr_days is not supported: a Store has no managed archive"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_restore_receipt_keeps_the_selected_recipe() {
        let recipe = "ab".repeat(32);
        let generation = "ef".repeat(32);
        let mut wire = json!({
            "parent": "00".repeat(16),
            "boundary": "fixture",
            "branch": "0",
            "version": "4",
            "at_ms": "10",
            "main_version": "4",
            "main_at_ms": "10",
            "base": "1",
            "unit": "1",
            "frame_end": "0",
            "activation": "1",
            "release_binding": "cd".repeat(32),
            "recipe": recipe,
        });
        assert!(serde_json::from_value::<Point>(wire.clone()).is_err());
        wire["generation"] = json!("0");
        assert!(serde_json::from_value::<Point>(wire.clone()).is_err());
        wire["generation"] = json!(generation);
        let point: Point = serde_json::from_value(wire).unwrap();
        let receipt = point
            .receipt(&"11".repeat(16), &"22".repeat(16), "/restored")
            .unwrap();
        assert_eq!(receipt["recipe"], recipe);
        assert_eq!(receipt["generation"], generation);
    }
}
