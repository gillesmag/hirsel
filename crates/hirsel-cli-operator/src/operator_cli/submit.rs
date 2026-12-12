//! Bind deploy input to an observed incarnation or absence before saving and submitting it.
use super::{
    Approvals, CodeStore, Source, Upload, config,
    context::Target,
    conversation::{Exchange, locate},
    decision::{self, DeployApprove},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location, Receipt, digest},
    source::Submission,
    submission,
    wait::Wait,
};
use crate::{
    launcher::session::Wire,
    operator::{Answer, Ask, Code, Forward, FrontChallenge, Input, Registration, StackCondition},
};
use hirsel_cli_args::{DeployOption as O, Request};
use hirsel_core_ids::hex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) struct Prepared {
    pub registration: Registration,
    pub input: Input,
    pub upload: Option<Upload>,
    pub source: Option<Source>,
    pub assets: Option<super::assets::AssetBundle>,
    pub approvals: Approvals,
}
impl Inputs {
    pub fn open(
        &self,
        bounds: &crate::operator::Bounds,
        saved_digest: Option<&str>,
    ) -> Result<Prepared, Failure> {
        let declaration = config::group(&self.manifest, self.member.as_deref(), &self.settings)?;
        self.prepare(bounds, saved_digest, declaration)
    }

    fn recipe_for<'a>(
        &'a self,
        declaration: &'a config::GroupPlan,
    ) -> Result<Option<&'a str>, Failure> {
        if let (Some(root), Some(recipe)) = (declaration.recipe.as_deref(), self.recipe.as_deref())
            && root != recipe
            && self.rollback.is_none()
        {
            return Err(Failure::input(
                "recipe",
                "recipe differs from the declared member",
            ));
        }
        let recipe = self.recipe.as_deref().or(declaration.recipe.as_deref());
        if recipe.is_none() && self.code.is_some() {
            return Err(Failure::input(
                "code-store",
                "a code store requires an attested recipe",
            ));
        }
        Ok(recipe)
    }

    fn attested_submission(
        &self,
        recipe: &str,
        lines: &[String],
        bounds: &crate::operator::Bounds,
    ) -> Result<Submission, Failure> {
        let read = |store| submission(None, Some(recipe), Some(store), lines, bounds, None);
        let missing = |error: &super::Error| {
            error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        };
        let invalid = |error| Failure::input("recipe", format!("recipe {recipe}: {error}"));
        if let Some(path) = &self.code {
            return read(CodeStore::new(path)).map_err(|error| {
                Failure::input(
                    "recipe",
                    format!("recipe {recipe} in {}: {error}", path.display()),
                )
            });
        }
        let compiler = hirsel_config_schema::user_config::compiler_store().map_err(Failure::io)?;
        let loose = compiler.join("code-store");
        match read(CodeStore::new(&loose)) {
            Ok(submission) => return Ok(submission),
            Err(error) if missing(&error) => (),
            Err(error) => return Err(invalid(error)),
        }
        let packs = compiler.join("packs");
        if packs.try_exists().map_err(Failure::io)? {
            let store = CodeStore::cache(&compiler).map_err(Failure::io)?;
            match read(store) {
                Ok(submission) => return Ok(submission),
                Err(error) if missing(&error) => (),
                Err(error) => return Err(invalid(error)),
            }
        }
        Err(Failure::recipe_not_local(format!(
            "recipe {recipe} is absent from {} and {}; pass --code-store DIR containing it",
            loose.display(),
            packs.display()
        )))
    }

    fn resolve_submission(
        &self,
        declaration: &config::GroupPlan,
        bounds: &crate::operator::Bounds,
        saved_digest: Option<&str>,
    ) -> Result<Submission, Failure> {
        if let Some(recipe) = self.recipe_for(declaration)? {
            return self.attested_submission(recipe, &declaration.approvals, bounds);
        }
        let (dir, package) = match &self.source {
            Some(root) => (Some(root.clone()), self.package.as_deref()),
            None => (self.manifest.parent().map(Path::to_owned), Some(".")),
        };
        submission(
            dir,
            package,
            None,
            &declaration.approvals,
            bounds,
            saved_digest,
        )
        .map_err(|e| Failure::input("input", e))
    }

    pub(super) fn prepare(
        &self,
        bounds: &crate::operator::Bounds,
        saved_digest: Option<&str>,
        declaration: config::GroupPlan,
    ) -> Result<Prepared, Failure> {
        let submission = self.resolve_submission(&declaration, bounds, saved_digest)?;
        self.prepare_registration(bounds, declaration, submission)
    }

    fn prepare_registration(
        &self,
        bounds: &crate::operator::Bounds,
        declaration: config::GroupPlan,
        (input, upload, source, approvals): Submission,
    ) -> Result<Prepared, Failure> {
        let mut registration = declaration.registration;
        if let Some(source) = &source {
            if source.manifest_digest != Some(declaration.manifest_digest) {
                return Err(Failure::input(
                    "manifest",
                    "package declaration changed during capture",
                ));
            }
            registration.packages.extend(
                source
                    .lock
                    .values()
                    .filter_map(|row| row.root().map(|root| root.0)),
            );
            registration.packages.sort_unstable();
            registration.packages.dedup();
        }
        if let Some(u) = &upload {
            use hirsel_core_ids::launch::GrantKind;
            if u.recipe.launch.target != bounds.target {
                return Err(Failure::input(
                    "target",
                    "attested recipe cannot run on the selected host",
                ));
            }
            let attested = u
                .recipe
                .launch
                .grants
                .iter()
                .filter(|g| g.kind == GrantKind::Secret)
                .filter_map(|g| match g.values.as_slice() {
                    [source, policy] if source.starts_with("sealed:") => {
                        Some((source.clone(), policy.clone()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            if attested != declaration.sealed {
                return Err(Failure::input(
                    "grants",
                    "sealed Secret bindings differ from the attested recipe",
                ));
            }
            if let Some(missing) = approvals.check(&u.recipe) {
                return Err(super::repair::unapproved(&self.manifest, missing));
            }
            if registration.record.is_some()
                && let Some(why) =
                    hirsel_core_driver::reachability::foreign_recording_refusal(&u.recipe)
            {
                return Err(Failure::input("recording", why));
            }
        }
        for class in &registration.classes {
            let Code::Pinned(recipe) = class.code else {
                continue;
            };
            let proof = upload.as_ref().ok_or_else(|| {
                Failure::input("template", "a Pinned class requires an attested code store")
            })?;
            hirsel_core_driver::code_admission::read_stored_recipe(
                &proof.store,
                hirsel_core_ids::ContentHash(recipe),
                &proof.limits,
            )
            .map_err(|why| {
                Failure::input("template", format!("Places `{}`: {why}", class.param))
            })?;
        }
        let assets = if declaration.assets.is_empty() || self.rollback.is_some() {
            None
        } else {
            let base = self.manifest.parent().unwrap_or(Path::new("."));
            let bundle = super::assets::AssetBundle::capture(
                base,
                &declaration.assets,
                &registration,
                source.as_ref(),
                upload.as_ref().map(|u| &u.recipe),
            )?;
            registration.assets = Some(bundle.manifest.clone());
            Some(bundle)
        };
        Ok(Prepared {
            registration,
            input,
            upload,
            source,
            assets,
            approvals,
        })
    }
}
pub fn deploy(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = super::finite::ContractMode::Submit;
    env.rerun = Some(req.rerun());
    if let Err(error) = submit(req, &mut env) {
        let usage = error.field() == Some("manifest");
        env.fail(error);
        if usage {
            return env.render_usage_error(json);
        }
    }
    env.render(json)
}
#[cfg(test)]
pub(super) fn submit_for_test(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    submit(req, env)
}

fn submit(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let (mut context, mut name, mut request, mut wait) = (None, None, None, None);
    let mut revision: Option<String> = None;
    let is_rollback = req.command.name == "rollback";
    let mut plan = false;
    let mut plan_out: Option<PathBuf> = None;
    let mut approve: Option<DeployApprove> = None;
    let mut offline = false;
    let mut inputs = Inputs {
        package: None,
        rollback: None,
        source: None,
        manifest: PathBuf::new(),
        member: None,
        settings: Vec::new(),
        recipe: None,
        code: None,
    };
    for o in req.options {
        let abs = |v: String| std::path::absolute(v).map_err(Failure::io);
        match o {
            O::Json => (),
            O::Plan => plan = true,
            O::PlanOut(v) => plan_out = Some(abs(v)?),
            O::DeployApprove(v) => approve = Some(DeployApprove::parse(&v)?),
            O::Offline => offline = true,
            O::Wait(limit) => {
                wait = Some(if is_rollback {
                    Wait::start(limit)?
                } else {
                    Wait::start_deploy(limit)?
                });
            }
            O::Revision(v) => revision = Some(v),
            O::Context(v) => context = Some(v),
            O::GroupName(v) => name = Some(v),
            O::RequestId(v) => request = Some(v),
            O::Recipe(v) => inputs.recipe = Some(v),
            O::CodeStore(v) => inputs.code = Some(abs(v)?),
            O::Setting(v) => inputs.settings.push(v),
            O::SourceDir(v) => inputs.source = Some(abs(v)?),
        }
    }
    if approve.is_some() && plan {
        return Err(Failure::input(
            "approve",
            "--approve cannot be combined with --plan",
        ));
    }
    if let Some(rev) = revision {
        if !is_rollback {
            return Err(Failure::input(
                "revision",
                "--revision is only accepted by rollback",
            ));
        }
        if req.positional.is_some() {
            return Err(Failure::input(
                "revision",
                "--revision cannot be combined with a positional ACTIVATION",
            ));
        }
        if name.is_some() {
            return Err(Failure::input(
                "group",
                "--revision rolls back every root of the stack and takes no --group",
            ));
        }
        if offline {
            return Err(Failure::input(
                "offline",
                "--revision queries the host for the saved stack revision and takes no --offline",
            ));
        }
        if !inputs.settings.is_empty() {
            return Err(Failure::input(
                "set",
                "--revision restores the host's saved stack state and takes no --set",
            ));
        }
        if inputs.recipe.is_some() || inputs.source.is_some() || inputs.code.is_some() {
            return Err(Failure::input(
                "revision",
                "--revision resolves retained releases on the host and takes no --recipe, --source or --code-store",
            ));
        }
        env.contract = if plan {
            super::finite::ContractMode::Plan
        } else if wait.is_some() {
            super::finite::ContractMode::Wait
        } else {
            super::finite::ContractMode::Submit
        };
        let d = super::request_id(request).map_err(|e| Failure::input("request-id", e))?;
        if context.as_deref() == Some("dev") {
            return Err(Failure::input(
                "context",
                "the dev session does not admit live deployments",
            ));
        }
        let target = Target::resolve(context.as_deref())?;
        super::stack::rollback(
            &rev,
            &target,
            &d,
            plan,
            approve.as_ref(),
            wait.as_ref(),
            env,
        )?;
        if let Some(path) = &plan_out {
            write_plan_out(path, env)?;
        }
        return Ok(());
    }
    let rollback = if is_rollback {
        Some(
            req.positional
                .as_deref()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    Failure::input(
                        "activation",
                        "select an activation as a decimal u64 or pass --revision REV",
                    )
                })?,
        )
    } else {
        None
    };
    inputs.rollback = rollback;
    if rollback.is_none() {
        inputs.package = req.positional;
    }
    if offline {
        if approve.is_some() {
            return Err(Failure::input(
                "approve",
                "--approve cannot be combined with --offline",
            ));
        }
        if !plan {
            return Err(Failure::input(
                "offline",
                "--offline requires --plan (live admission requires a host)",
            ));
        }
        if wait.is_some() {
            return Err(Failure::input(
                "wait",
                "--offline makes no host connection and takes no --wait",
            ));
        }
        if context.is_some() {
            return Err(Failure::input(
                "context",
                "--offline makes no host connection and takes no --context",
            ));
        }
    }
    if inputs.source.is_some() && inputs.recipe.is_some() {
        return Err(Failure::input(
            "input",
            "choose DIR [--source ROOT] or --recipe R [--code-store DIR]",
        ));
    }
    let package_dir = Path::new(inputs.package.as_deref().unwrap_or("."));
    let direct_file;
    if let Some(root) = &inputs.source {
        if package_dir != Path::new(".")
            && !package_dir
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(Failure::input(
                "source",
                "package must be relative to the source root",
            ));
        }
        let candidate = root.join(package_dir);
        direct_file = !candidate.is_dir()
            && (candidate.is_file() || package_dir.extension().is_some_and(|e| e == "hcfg"));
        if direct_file {
            inputs.manifest = candidate;
            let parent = package_dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_owned());
            inputs.package = Some(parent);
        } else {
            inputs.manifest = candidate.join("hirsel.hcfg");
        }
    } else {
        let selected = std::path::absolute(package_dir).map_err(Failure::io)?;
        direct_file = !selected.is_dir()
            && (selected.is_file() || selected.extension().is_some_and(|e| e == "hcfg"));
        inputs.manifest = if direct_file {
            selected
        } else {
            selected.join("hirsel.hcfg")
        };
    }
    if !inputs.manifest.try_exists().map_err(Failure::io)? {
        if direct_file {
            return Err(Failure::input(
                "manifest",
                format!("deploy manifest not found: {}", inputs.manifest.display()),
            ));
        }
        return Err(Failure::input(
            "manifest",
            "deploy requires hirsel.hcfg in the selected directory. See https://github.com/hirsel-lang/hirsel/blob/main/docs/FIRST-DAY.md#deploy-a-place",
        ));
    }
    env.contract = if plan {
        super::finite::ContractMode::Plan
    } else if wait.is_some() {
        super::finite::ContractMode::Wait
    } else {
        super::finite::ContractMode::Submit
    };
    let declaration = config::Declaration::read(&inputs.manifest, &inputs.settings)?;
    if inputs.source.is_some() && inputs.code.is_some() && !declaration.is_stack() {
        return Err(Failure::input(
            "code-store",
            "a code store requires an attested recipe",
        ));
    }
    if offline {
        offline_plan(inputs, declaration, name.as_deref(), env)?;
        if let Some(path) = &plan_out {
            write_plan_out(path, env)?;
        }
        return Ok(());
    }
    let d = super::request_id(request).map_err(|e| Failure::input("request-id", e))?;
    if context.as_deref() == Some("dev") {
        return Err(Failure::input(
            "context",
            "the dev session does not admit live deployments",
        ));
    }
    let target = Target::resolve(context.as_deref())?;
    if declaration.is_stack() && rollback.is_none() {
        if name.is_some() {
            return Err(Failure::input(
                "group",
                "a stack deployment requires a whole-host context and includes every root",
            ));
        }
        super::stack::submit(
            inputs,
            declaration,
            &target,
            &d,
            plan,
            approve.as_ref(),
            wait.as_ref(),
            env,
        )?;
        if let Some(path) = &plan_out {
            write_plan_out(path, env)?;
        }
        return Ok(());
    }
    inputs.member = super::observe::selection(name.as_deref())?.map(|(name, _)| name.to_owned());
    let authority = target.authority()?;
    let loc = Location::new(authority, &d)?;
    let prior = loc.read()?;
    if prior
        .as_ref()
        .is_some_and(|row| row.inputs.rollback != rollback)
    {
        return Err(Failure::input(
            "request-id",
            "request ID already names another intent",
        ));
    }
    let mut historical_subject = None;
    if let Some(activation) = rollback {
        let (selected, incarnation) = super::observe::selection(name.as_deref())?
            .ok_or_else(|| Failure::input("group", "select a group"))?;
        if let Some(row) = &prior {
            inputs.recipe = row.inputs.recipe.clone();
            inputs.code = row.inputs.code.clone();
        } else {
            let (subject, root) = match target.query(
                authority,
                &Ask::Historical(selected.into(), incarnation, activation),
                wait.as_ref(),
            )? {
                Answer::Historical(p, root) => (p, root),
                Answer::Error(crate::operator::Class::UnknownGroup, _) => {
                    return Err(Failure::negative(
                        super::finite::RefusalCode::UnknownGroup,
                        "no matching group incarnation",
                    ));
                }
                Answer::Error(crate::operator::Class::UnknownActivation, _) => {
                    return Err(Failure::negative(
                        super::finite::RefusalCode::UnknownActivation,
                        "no supported release at this activation in the selected incarnation",
                    ));
                }
                Answer::Error(c, v) => return Err(Failure::authority(c, v)),
                _ => return Err(Failure::damaged("expected historical release")),
            };
            if subject.name != selected || incarnation.is_some_and(|i| i != subject.generation) {
                return Err(Failure::damaged("historical release names another group"));
            }
            let root = hirsel_core_ids::ContentHash(
                root.try_into()
                    .map_err(|_| Failure::damaged("invalid assembly identity"))?,
            );
            let state = target.state()?;
            let records = crate::launcher::objects::Records::read_only(&state.join("objects"))
                .map_err(Failure::io)?;
            let record = records.assembly(root).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Failure::negative(
                    super::finite::RefusalCode::ImageGone,
                    "historical assembly is unavailable",
                ),
                _ => Failure::io(e),
            })?;
            inputs.recipe = Some(record.recipe.to_string());
            inputs.code = Some(state.join("code"));
            historical_subject = Some(subject);
        }
    }
    let names = declaration.members();
    let single = match (inputs.member.as_deref(), names.as_slice()) {
        (Some(name), _) => name,
        (None, [name]) => name,
        _ => return Err(Failure::input("group", "select a root")),
    };
    let bounds = target.bounds(authority, wait.as_ref().map(Wait::observer))?;
    let group = declaration
        .group(single)
        .map_err(|why| Failure::input("manifest", why))?;
    let prepared = inputs.prepare(
        &bounds,
        prior.as_ref().map(|r| r.input_digest.as_str()),
        group,
    )?;
    let selected = name
        .as_deref()
        .or(Some(prepared.registration.name.as_str()));
    let (name, incarnation) = super::observe::selection(selected)?
        .ok_or_else(|| Failure::input("group", "select a group"))?;
    if prepared.registration.name != name {
        return Err(Failure::input(
            "group",
            "group contradicts the selected target",
        ));
    }
    let subject = match (prior, historical_subject) {
        (Some(r), _) => r.precondition()?,
        (_, Some(p)) => p,
        (None, None) => {
            match target.query(authority, &Ask::ObserveGroup(name.into()), wait.as_ref())? {
                Answer::Precondition(p) => p,
                Answer::Error(c, v) => return Err(Failure::authority(c, v)),
                _ => return Err(Failure::damaged("expected group precondition")),
            }
        }
    };
    if incarnation.is_some_and(|id| id != subject.generation) {
        return Err(Failure::input("group", "group incarnation changed"));
    }
    if subject.name != name || rollback.is_some() && subject.predecessor.is_none() {
        return Err(Failure::input(
            "group",
            "target does not match the requested group or expected absence",
        ));
    }
    if subject.predecessor.is_none() && prepared.upload.is_some() && !prepared.registration.trusted
    {
        return Err(super::repair::untrusted_author());
    }
    let subject_name = subject.name.clone();
    let subject_generation = subject.generation;
    let ask = save_intent(
        &loc,
        &d,
        subject,
        inputs,
        prepared.registration,
        prepared.input,
        prepared.approvals,
        plan,
    )?;
    loc.announce()?;
    locate(env, &target, &loc, authority, &d);
    Exchange {
        target: &target,
        authority,
        d: &d,
        upload: prepared.upload.as_ref(),
        source: prepared.source.as_ref(),
        assets: prepared.assets.as_ref(),
        location: &loc,
        wait: wait.as_ref(),
        plan,
    }
    .run(&ask, env)?;
    if env.outcome.kind == "AlreadyAt" {
        env.target_mut()["group"] = json!(subject_name);
        env.target_mut()["incarnation"] = json!(subject_generation.to_string());
    }
    if let Some(approve) = approve.as_ref() {
        decision::auto_approve(
            &target,
            authority,
            &d,
            &loc,
            prepared.upload.as_ref(),
            prepared.source.as_ref(),
            prepared.assets.as_ref(),
            wait.as_ref(),
            approve,
            env,
        )?;
    }
    if let Some(path) = &plan_out {
        write_plan_out(path, env)?;
    }
    Ok(())
}

fn write_plan_out(path: &Path, env: &Envelope) -> Result<(), Failure> {
    use std::io::Write as _;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(Failure::io)?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Failure::io)?;
    let mut bytes = serde_json::to_vec_pretty(env).map_err(|e| Failure::input("plan-out", e))?;
    bytes.push(b'\n');
    file.write_all(&bytes).map_err(Failure::io)?;
    let (_, staged) = file.into_parts();
    hirsel_durable_publish::durable_publish(&staged, path).map_err(Failure::io)?;
    staged.keep().map(drop).map_err(|e| Failure::io(e.error))
}

pub(super) fn save_intent(
    loc: &Location,
    d: &[u8],
    subject: crate::operator::Precondition,
    inputs: Inputs,
    registration: Registration,
    input: Input,
    approvals: Approvals,
    plan: bool,
) -> Result<Ask, Failure> {
    let pre = hex::encode(&subject.encode());
    let input_digest = digest(&input);
    let ask = intent(d, subject, registration, input, approvals, plan)?;
    loc.save(&Receipt {
        id: loc.id.clone(),
        intent_digest: digest(&ask),
        input_digest,
        subject: pre,
        inputs,
    })?;
    Ok(ask)
}

/// The Register, for an absent group, or Begin that request `d` sends.
pub(super) fn intent(
    d: &[u8],
    subject: crate::operator::Precondition,
    registration: Registration,
    input: Input,
    approvals: Approvals,
    plan: bool,
) -> Result<Ask, Failure> {
    let Approvals { foreign, exec } = approvals;
    let registration = Box::new(registration);
    Ok(if subject.predecessor.is_none() {
        Ask::Register(
            d.to_vec(),
            registration,
            input,
            foreign,
            exec,
            subject,
            plan,
        )
    } else {
        Ask::Begin(
            d.to_vec(),
            subject,
            input.try_into().map_err(|e| Failure::input("input", e))?,
            foreign,
            exec,
            registration,
            plan,
        )
    })
}

fn registration_json(g: &Registration, spread: Option<&[String]>) -> Value {
    json!({
        "name": g.name,
        "tenant": g.tenant,
        "listen": g.listen,
        "trusted": g.trusted,
        "memory_bytes": g.memory.map(|v| v.to_string()),
        "args": g.args,
        "package_roots": g.packages.iter().map(|v| hex::encode(v)).collect::<Vec<_>>(),
        "recording": g.record.as_ref().map(|r| json!({
            "retention_seconds": r.retention_s.to_string(),
        })),
        "pitr_days": g.pitr_days,
        "spread": spread,
        "places": g.classes.iter().map(|class| super::preview::class_json(class, &g.tenant, &g.name, true)).collect::<Vec<_>>(),
        "fronts": g.fronts.iter().map(|front| {
            let names: Vec<_> = front.names.iter().map(|name| {
                let challenge = match name.challenge.as_ref() {
                    Some(FrontChallenge::Http01) => "http-01",
                    Some(FrontChallenge::TlsAlpn01) => "tls-alpn-01",
                    None if name.name.starts_with("*.") => "dns-01",
                    None => "tls-alpn-01",
                    Some(FrontChallenge::Dns01) => "dns-01",
                };
                json!({"name": name.name, "challenge": challenge})
            }).collect();
            let forward = match &front.forward {
                Forward::Http(_) => "http",
                Forward::Stream => "stream",
                Forward::Turn(_) => "turn",
            };
            json!({"names": names, "forward": forward})
        }).collect::<Vec<_>>(),
        "assets": g.assets.as_ref().map(|a| json!({
            "roots": a.roots,
            "files": a.files.len(),
        })),
    })
}

fn offline_resolve_member(
    inputs: &Inputs,
    bounds: &crate::operator::Bounds,
    group: config::GroupPlan,
    plan: &mut Value,
    text: &mut Vec<String>,
) -> Result<(Registration, Option<(Input, Approvals)>), Failure> {
    let recipe = inputs.recipe_for(&group)?;
    plan["recipe"] = json!(recipe);
    plan["recipe_resolved"] = json!(false);
    let resolve_locally = recipe.is_some()
        || inputs.source.is_some()
        || inputs
            .manifest
            .file_name()
            .is_some_and(|name| name == "hirsel.hcfg");
    if !resolve_locally {
        return Ok((group.registration, None));
    }
    match inputs.resolve_submission(&group, bounds, None) {
        Ok(submission) => {
            let prepared = inputs.prepare_registration(bounds, group, submission)?;
            plan["recipe_resolved"] = json!(prepared.upload.is_some());
            if let Some(raw) = prepared
                .upload
                .as_ref()
                .and_then(|upload| upload.recipe.launch.sizing.as_deref())
            {
                let proof = crate::sizing::read(raw).map_err(Failure::damaged)?;
                plan["sizing"] = proof.json;
                text.extend(proof.lines);
            }
            Ok((
                prepared.registration,
                Some((prepared.input, prepared.approvals)),
            ))
        }
        Err(error) if error.is_recipe_not_local() => {
            plan["recipe_unresolved"] = json!(error.to_string());
            Ok((group.registration, None))
        }
        Err(error) => Err(error),
    }
}

/// A live precondition with every optional field present at its widest, so an offline
/// frame is never smaller than the live one.
fn widest_subject(name: &str) -> crate::operator::Precondition {
    crate::operator::Precondition {
        name: name.to_owned(),
        generation: u64::MAX,
        predecessor: Some(u64::MAX),
        assembly: vec![0; 32],
        store_id: Some(crate::operator::CatalogStore {
            hi: u64::MAX,
            lo: u64::MAX,
        }),
        policy_digest: vec![0; 32],
    }
}

fn offline_plan(
    mut inputs: Inputs,
    declaration: config::Declaration,
    selected: Option<&str>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let offline_state = Path::new(crate::launcher::up::STATE);
    let policy = crate::launch_settings::HostPolicy::resolve(
        &mut hirsel_config_schema::launch::Assignments::default(),
        None,
    )
    .map_err(Failure::damaged)?;
    let bounds = super::bounds::to_wire(
        &hirsel_core_driver::code_admission::limits::control_limits(),
        policy,
        offline_state,
    )
    .map_err(Failure::io)?;
    env.set_target(json!({
        "mode": "offline",
        "state": offline_state,
        "target": bounds.target,
    }));
    env.set_outcome("Planned", super::finite::Effect::None);
    if declaration.is_stack() {
        if selected.is_some() {
            return Err(Failure::input(
                "group",
                "a stack deployment requires a whole-host context and includes every root",
            ));
        }
        let mut roots = Vec::new();
        let mut stack_roots = Some(Vec::new());
        let mut desired = None;
        let mut first_root = None;
        for member in declaration.members() {
            let group = declaration
                .group(member)
                .map_err(|why| Failure::input("manifest", why))?;
            let job = group.job;
            let stack_dependencies = group.dependencies.clone();
            if !job && first_root.is_none() {
                first_root = Some(member.to_owned());
            }
            desired = Some(hex::encode(&group.desired_digest));
            let spread = group.spread.clone();
            let dependencies = group
                .dependencies
                .iter()
                .map(|dep| {
                    let condition = match dep.condition {
                        StackCondition::StackStarted => "started",
                        StackCondition::StackHealthy => "healthy",
                        StackCondition::StackCompletedJob => "completed_job",
                    };
                    json!({
                        "group": dep.group,
                        "condition": condition,
                        "optional": dep.optional,
                    })
                })
                .collect::<Vec<_>>();
            let mut member_inputs = inputs.clone();
            member_inputs.member = Some(member.to_owned());
            let mut root = json!({
                "group": member,
                "role": if job { "Job" } else { "Root" },
                "dependencies": dependencies,
            });
            let (registration, input) =
                offline_resolve_member(&member_inputs, &bounds, group, &mut root, &mut env.text)?;
            super::pitr::offline_retention_refusal(member, &registration)?;
            root["create"] = registration_json(&registration, spread.as_deref());
            roots.push(root);
            stack_roots = match (stack_roots, input) {
                (Some(mut stack_roots), Some((input, approvals))) => {
                    let ask = intent(
                        &[0; 16],
                        widest_subject(member),
                        registration,
                        input,
                        approvals,
                        true,
                    )?;
                    stack_roots.push(super::stack::stack_root(&ask, stack_dependencies, job));
                    Some(stack_roots)
                }
                _ => None,
            };
        }
        let stack_name = declaration
            .stack_name
            .or(first_root)
            .ok_or_else(|| Failure::input("manifest", "missing stack root"))?;
        // Every root resolved: the StackSave a live deploy sends must fit one frame.
        if let Some(stack_roots) = stack_roots {
            super::stack::fits_frame(&crate::operator::StackPlan {
                name: stack_name.clone(),
                previous: Some(vec![0; 32]),
                parallel: stack_roots.len() as u64,
                roots: stack_roots,
            })?;
        }
        env.set_result(json!({
            "mode": "offline",
            "stack": stack_name,
            "desired_digest": desired,
            "roots": roots,
        }));
        return Ok(());
    }
    inputs.member = super::observe::selection(selected)?.map(|(name, _)| name.to_owned());
    let names = declaration.members();
    let single = match (inputs.member.as_deref(), names.as_slice()) {
        (Some(name), _) => name,
        (None, [only]) => only,
        _ => return Err(Failure::input("group", "select a root")),
    };
    let group = declaration
        .group(single)
        .map_err(|why| Failure::input("manifest", why))?;
    let desired = hex::encode(&group.desired_digest);
    let spread = group.spread.clone();
    let mut result = json!({
        "mode": "offline",
        "desired_digest": desired,
    });
    let (registration, _) =
        offline_resolve_member(&inputs, &bounds, group, &mut result, &mut env.text)?;
    super::pitr::offline_retention_refusal(single, &registration)?;
    result["create"] = registration_json(&registration, spread.as_deref());
    env.set_result(result);
    Ok(())
}
