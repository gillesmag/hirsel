//! The controlling terminal and data file both produce a host_v1.Decision.
use super::{
    Source, Upload, config,
    context::Target,
    conversation::{Exchange, current, locate, plan_json},
    finite::{Envelope, Failure},
    receipt::{Location, digest},
    saved_plan::{self, SavedPlan},
    wait::Wait,
};
use crate::operator::{Answer, Ask, DecisionStage, DeployPlan, Fates, HeldFate, Input, Verdict};
use hirsel_cli_args::{DecideOption as O, Request};
use hirsel_config_schema::host_v1 as h;
use hirsel_core_ids::hex;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

fn paths(plan: &DeployPlan) -> BTreeSet<&[u8]> {
    plan.facts
        .triggers
        .rows
        .iter()
        .filter(|r| r.class == 1)
        .map(|r| r.path.as_slice())
        .collect()
}

fn choice(text: &str) -> Result<h::Fate, Failure> {
    match text {
        "release" => Ok(h::Fate::Release),
        "cancel" => Ok(h::Fate::Cancel),
        _ => Err(Failure::input("fates", "expected release or cancel")),
    }
}
fn line(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    prompt: &str,
) -> Result<String, Failure> {
    write!(writer, "{prompt} ")
        .and_then(|()| writer.flush())
        .map_err(Failure::io)?;
    let mut s = String::new();
    reader.read_line(&mut s).map_err(Failure::io)?;
    Ok(s.trim().to_owned())
}
pub(super) fn read_verdict(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<h::Verdict, Failure> {
    Ok(
        match line(reader, writer, "Verdict (approve/refuse)?")?.as_str() {
            "approve" => h::Verdict::Approve,
            "refuse" => h::Verdict::Refuse,
            _ => {
                return Err(Failure::input(
                    "verdict",
                    "an explicit approve or refuse is required",
                ));
            }
        },
    )
}
pub(super) fn interactive(
    p: &DeployPlan,
    h: &[u8],
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<h::Decision, Failure> {
    writeln!(
        writer,
        "{}",
        serde_json::to_string_pretty(&plan_json(p, h)).unwrap()
    )
    .map_err(Failure::io)?;
    for line in super::grants_text(&p.facts.grants) {
        writeln!(writer, "{line}").map_err(Failure::io)?;
    }
    let verdict = read_verdict(reader, writer)?;
    let paths = paths(p);
    let mut all = None;
    let mut entries = Vec::new();
    if verdict == h::Verdict::Approve && !paths.is_empty() {
        let coverage = line(reader, writer, "Fates (each, release all, cancel all)?")?;
        match coverage.as_str() {
            "release all" => all = Some(h::Fate::Release),
            "cancel all" => all = Some(h::Fate::Cancel),
            "each" => {
                for path in paths {
                    let name = std::str::from_utf8(path).map_err(Failure::damaged)?;
                    let fate = choice(&line(
                        reader,
                        writer,
                        &format!("{name:?} (release/cancel)?"),
                    )?)?;
                    entries.push((name.to_owned(), fate));
                }
            }
            _ => {
                return Err(Failure::input(
                    "fates",
                    "expected each, release all or cancel all",
                ));
            }
        }
    }
    Ok(h::Decision {
        plan_digest: hex::encode(h),
        verdict,
        all,
        entries,
    })
}
pub(super) fn frame(
    id: &[u8],
    plan: &DeployPlan,
    hash: &[u8],
    doc: h::Decision,
) -> Result<Ask, Failure> {
    if hex::decode(&doc.plan_digest).as_deref() != Some(hash) {
        return Err(Failure::input("plan_digest", "the held plan changed"));
    }
    let convert = |v| match v {
        h::Fate::Release => HeldFate::Release,
        h::Fate::Cancel => HeldFate::Cancel,
    };
    let mut fates = Fates {
        all: doc.all.map(convert),
        entries: doc
            .entries
            .into_iter()
            .map(|(p, f)| (p.into_bytes(), convert(f)))
            .collect(),
    };
    fates.entries.sort_by(|a, b| a.0.cmp(&b.0));
    let held = paths(plan);
    let valid = match doc.verdict {
        h::Verdict::Refuse => fates.entries.is_empty() && fates.all.is_none(),
        h::Verdict::Approve if fates.all.is_some() => !held.is_empty() && fates.entries.is_empty(),
        h::Verdict::Approve => held
            .into_iter()
            .eq(fates.entries.iter().map(|(p, _)| p.as_slice())),
    };
    if !valid {
        return Err(Failure::input(
            "fates",
            "choices must cover exactly the held paths",
        ));
    }
    Ok(Ask::Decide(
        id.into(),
        hash.into(),
        match doc.verdict {
            h::Verdict::Refuse => Verdict::Refuse,
            h::Verdict::Approve => Verdict::Approve(fates),
        },
    ))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DeployApprove {
    Held,
    All,
    File(PathBuf),
}

impl DeployApprove {
    pub(super) fn parse(raw: &str) -> Result<Self, Failure> {
        match raw {
            "held" => Ok(Self::Held),
            "all" => Ok(Self::All),
            _ => match raw.strip_prefix('@').filter(|p| !p.is_empty()) {
                Some(path) => Ok(Self::File(PathBuf::from(path))),
                None => Err(Failure::input("approve", "expected held, all or @FILE")),
            },
        }
    }
}

pub(super) fn approve_plan_decision(
    plan: &DeployPlan,
    hash: &[u8],
) -> Result<h::Decision, Failure> {
    let mut entries = Vec::new();
    for path in paths(plan) {
        let name = std::str::from_utf8(path).map_err(Failure::damaged)?;
        entries.push((name.to_owned(), h::Fate::Release));
    }
    Ok(h::Decision {
        plan_digest: hex::encode(hash),
        verdict: h::Verdict::Approve,
        all: None,
        entries,
    })
}

pub(super) fn load_approval_file(
    path: &Path,
    plan: &DeployPlan,
    hash: &[u8],
) -> Result<h::Decision, Failure> {
    let bytes = std::fs::read(path).map_err(Failure::io)?;
    if let Ok(reply) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        let saved = SavedPlan::parse(&reply)?;
        let current_json = plan_json(plan, hash);
        saved.check(&current_json)?;
        return Ok(h::Decision {
            plan_digest: saved.digest.to_owned(),
            verdict: h::Verdict::Approve,
            all: None,
            entries: saved
                .held_paths()
                .into_iter()
                .map(|p| (p, h::Fate::Release))
                .collect(),
        });
    }
    config::decode(bytes.as_slice())
}

fn prepare_recording(target: &Target, dir: &str) -> Result<(), Failure> {
    if target.is_local() {
        crate::launcher::private_dir(dir.into()).map_err(Failure::io)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn auto_approve(
    target: &Target,
    authority: u128,
    d: &[u8],
    loc: &Location,
    upload: Option<&Upload>,
    source: Option<&Source>,
    assets: Option<&super::assets::AssetBundle>,
    wait: Option<&Wait>,
    approve: &DeployApprove,
    env: &mut Envelope,
) -> Result<(), Failure> {
    for _ in 0..8 {
        if env.outcome.kind != "AwaitDecision" {
            break;
        }
        let (plan, hash) = current(target, authority, d, wait)?;
        let doc = match approve {
            DeployApprove::All => approve_plan_decision(&plan, &hash)?,
            DeployApprove::Held => {
                let facts = &plan.facts;
                // The platform requires an explicit decision unless the import
                // attests an empty migration (platform-preview.migration_needs_decision).
                let no_migration = facts.migration.as_ref().is_some_and(|migration| {
                    migration.changes.is_empty()
                        && migration.digest == Sha256::digest([]).as_slice()
                });
                let pure_held = facts.stage == DecisionStage::Prepared
                    && facts.grants.added.is_empty()
                    && facts.approvals.is_none()
                    && facts.classes.is_empty()
                    && no_migration
                    && facts.triggers.unmatched.is_empty()
                    && !paths(&plan).is_empty();
                if !pure_held {
                    break;
                }
                approve_plan_decision(&plan, &hash)?
            }
            DeployApprove::File(path) => load_approval_file(path, &plan, &hash)?,
        };
        let decide_ask = frame(d, &plan, &hash, doc)?;
        loc.decision(&decide_ask)?;
        loc.announce()?;
        if matches!(decide_ask, Ask::Decide(_, _, Verdict::Approve(_)))
            && let Some(display) = &plan.facts.approvals
        {
            if let Some(upload) = upload {
                let expected = crate::launcher::deploy_foreign_lines(&upload.recipe, upload.root);
                if upload.root.0.as_slice() != display.r || !display.text.starts_with(&expected) {
                    return Err(Failure::damaged(
                        "host display contradicts the attested recipe",
                    ));
                }
            }
            loc.save_display(&display.r, &display.text)?;
        }
        if plan.facts.stage == DecisionStage::Creation
            && matches!(decide_ask, Ask::Decide(_, _, Verdict::Approve(_)))
            && let Some(record) = plan.create.as_ref().and_then(|c| c.record.as_ref())
        {
            prepare_recording(target, &record.dir)?;
        }
        env.next.clear();
        env.text.clear();
        Exchange {
            target,
            authority,
            d,
            upload,
            source,
            assets,
            location: loc,
            wait,
            plan: false,
        }
        .run(&decide_ask, env)?;
        if matches!(approve, DeployApprove::File(_)) {
            break;
        }
    }
    Ok(())
}

pub(super) enum DecisionSource {
    Terminal,
    File(String),
    Approve {
        path: Option<String>,
        digest: String,
        held: Vec<String>,
    },
}

pub(super) struct Approval {
    path: String,
    contents: String,
}

impl Approval {
    pub(super) fn write(self) -> Result<(), Failure> {
        let path = Path::new(&self.path);
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Failure::io)?;
        file.write_all(self.contents.as_bytes())
            .map_err(Failure::io)?;
        let (_, staged) = file.into_parts();
        hirsel_host_tools::durable_publish_new(&staged, path)
            .map_err(|e| Failure::input("approve", e))?;
        staged.keep().map(drop).map_err(|e| Failure::io(e.error))
    }
}

impl DecisionSource {
    pub(super) fn read(
        self,
        interactive: impl FnOnce(&mut BufReader<File>, &mut File) -> Result<h::Decision, Failure>,
    ) -> Result<(h::Decision, Option<Approval>), Failure> {
        let decision = match self {
            Self::Approve { path, digest, held } => {
                let entries = held
                    .iter()
                    .map(|entry| format!("({}, Release)", hirsel_config_schema::quote(entry)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let contents = format!(
                    "host_v1.Decision(plan_digest: \"{}\", verdict: Approve, entries: [{entries}])\n",
                    digest
                );
                let doc = config::decode(contents.as_bytes())?;
                let approval = path.map(|path| Approval { path, contents });
                return Ok((doc, approval));
            }
            Self::File(path) if path == "-" => config::decode(io::stdin().lock())?,
            Self::File(path) => config::decode(File::open(path).map_err(Failure::io)?)?,
            Self::Terminal => {
                let mut tty = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/tty")
                    .map_err(|_| {
                        Failure::blocked(
                            super::finite::RefusalCode::DecisionInputRequired,
                            "supply --decision FILE or a controlling terminal",
                        )
                    })?;
                let mut reader = BufReader::new(tty.try_clone().map_err(Failure::io)?);
                interactive(&mut reader, &mut tty)?
            }
        };
        Ok((decision, None))
    }
}

pub(crate) fn decide(compiler: hirsel_core_ids::CompilerIdentity, mut req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read("op decide");
    env.contract = super::finite::ContractMode::Submit;
    let reply = match req
        .positional
        .as_deref()
        .and_then(|op| op.strip_prefix('@'))
    {
        Some(path) => match saved_plan::read(path) {
            Ok(reply)
                if matches!(reply["command"].as_str(), Some("add" | "update"))
                    || (reply["command"] == "op decide"
                        && matches!(
                            reply["result"]["action"].as_str(),
                            Some("add" | "update")
                        )) =>
            {
                return super::package::decide(compiler, req, reply, json);
            }
            Ok(reply) => Some(reply),
            Err(f) => {
                env.fail(f);
                return env.render(json);
            }
        },
        None => None,
    };
    let result = (|| {
        let saved = reply.as_ref().map(SavedPlan::parse).transpose()?;
        if let Some(plan) = &saved {
            req.positional = Some(plan.id.into());
        }
        apply(req, saved.as_ref(), &mut env)
    })();
    if let Err(f) = result {
        env.fail(f);
    }
    env.render(json)
}
fn apply(
    req: Request<O>,
    saved: Option<&SavedPlan<'_>>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let op = req.positional.as_deref();
    let mut source = DecisionSource::Terminal;
    let mut approve_plan_reply = None;
    let mut context = None;
    let mut wait = None;
    for option in req.options {
        match option {
            O::DecisionFile(_) | O::Approve(_) if !matches!(source, DecisionSource::Terminal) => {
                return Err(Failure::input(
                    "decision",
                    "choose one of --approve and --decision",
                ));
            }
            O::DecisionFile(path) => source = DecisionSource::File(path),
            O::Approve(path) => {
                if let Some(plan) = saved {
                    source = DecisionSource::Approve {
                        path: Some(path),
                        digest: plan.digest.to_owned(),
                        held: plan.held_paths(),
                    };
                } else if let Some(plan_path) = path.strip_prefix('@').filter(|p| !p.is_empty()) {
                    let reply = saved_plan::read(plan_path)?;
                    let plan = SavedPlan::parse(&reply)?;
                    if op.is_some_and(|expected| expected != plan.id) {
                        return Err(Failure::input(
                            "approve",
                            "saved plan names another operation",
                        ));
                    }
                    source = DecisionSource::Approve {
                        path: None,
                        digest: plan.digest.to_owned(),
                        held: plan.held_paths(),
                    };
                    approve_plan_reply = Some(reply);
                } else {
                    return Err(Failure::input("approve", "--approve requires @PLAN.json"));
                }
            }
            O::Context(value) => context = Some(value),
            O::Wait(value) => {
                wait = Some(Wait::start(value)?);
                env.contract = super::finite::ContractMode::Wait;
            }
            O::Json => (),
        }
    }
    let approve_plan = approve_plan_reply
        .as_ref()
        .map(SavedPlan::parse)
        .transpose()?;
    let saved = saved.or(approve_plan.as_ref());
    if let Some(op) = op.filter(|s| s.starts_with("store/")) {
        if let Some(context) = context {
            return super::pitr_decision::decide_host(
                &context,
                op,
                saved,
                source,
                wait.as_ref(),
                env,
            );
        }
        if saved.is_some_and(|p| p.authority.is_some()) {
            return Err(Failure::context("select the restore host with --context"));
        }
        return super::pitr_decision::decide(op, saved, source, wait.as_ref(), env);
    }
    let (authority, id) = hirsel_cli_args::operation_id(req.positional.as_deref())
        .map_err(|e| Failure::input("operation", e))?;
    let target = Target::resolve(context.as_deref())?;
    let loc = Location::new(authority, &id)?;
    let (principal, input) =
        match target.query(authority, &Ask::Status(id.into()), wait.as_ref())? {
            Answer::State(d, principal, _, input, _) if d == id => (principal, input),
            Answer::Error(c, v) => return Err(Failure::authority(c, v)),
            _ => return Err(Failure::damaged("expected the requested row")),
        };
    locate(env, &target, &loc, authority, &id);
    let (plan, hash) = current(&target, authority, &id, wait.as_ref())?;
    env.set_result(plan_json(&plan, &hash));
    env.result_mut()["principal"] = super::principal_json(&principal);
    if let Some(saved) = saved {
        saved.check(env.result_ref())?;
    }
    let (doc, approval) = source.read(|reader, tty| interactive(&plan, &hash, reader, tty))?;
    let ask = frame(&id, &plan, &hash, doc)?;
    let mut prepared = None;
    if matches!(ask, Ask::Decide(_, _, Verdict::Approve(_)))
        && matches!(input, Input::Attested(..) | Input::Source(_))
    {
        if let Some(receipt) = loc.read()? {
            let p = receipt.inputs.open(
                &target.bounds(authority, wait.as_ref().map(Wait::observer))?,
                Some(&receipt.input_digest),
            )?;
            if digest(&p.input) != hex::encode(&plan.input_digest)
                || receipt.intent_digest != hex::encode(&plan.intent_digest)
            {
                return Err(Failure::input(
                    "input",
                    "local input differs from the held request",
                ));
            }
            prepared = Some(p);
        } else if matches!(input, Input::Attested(..))
            || matches!(
                plan.facts.stage,
                DecisionStage::Creation | DecisionStage::Class
            )
        {
            return Err(Failure::blocked(
                super::finite::RefusalCode::InputRequired,
                "the original upload coordinates are required",
            ));
        }
    }
    if let Some(approval) = approval {
        approval.write()?;
    }
    loc.decision(&ask)?;
    loc.announce()?;
    if matches!(ask, Ask::Decide(_, _, Verdict::Approve(_)))
        && let Some(display) = &plan.facts.approvals
    {
        if let Some(upload) = prepared.as_ref().and_then(|p| p.upload.as_ref()) {
            let expected = crate::launcher::deploy_foreign_lines(&upload.recipe, upload.root);
            if upload.root.0.as_slice() != display.r || !display.text.starts_with(&expected) {
                return Err(Failure::damaged(
                    "host display contradicts the attested recipe",
                ));
            }
        }
        loc.save_display(&display.r, &display.text)?;
    }
    if plan.facts.stage == DecisionStage::Creation
        && matches!(ask, Ask::Decide(_, _, Verdict::Approve(_)))
        && let Some(record) = plan.create.as_ref().and_then(|c| c.record.as_ref())
    {
        prepare_recording(&target, &record.dir)?;
    }
    Exchange {
        target: &target,
        authority,
        d: &id,
        upload: prepared.as_ref().and_then(|p| p.upload.as_ref()),
        source: prepared.as_ref().and_then(|p| p.source.as_ref()),
        assets: prepared.as_ref().and_then(|p| p.assets.as_ref()),
        location: &loc,
        wait: wait.as_ref(),
        plan: false,
    }
    .run(&ask, env)
}

#[cfg(test)]
mod laws;
