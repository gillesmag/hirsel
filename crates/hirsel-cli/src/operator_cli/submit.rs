//! Bind deploy input to an observed incarnation or absence before saving and submitting it.
use super::{
    Approvals, Source, Upload, config,
    context::Target,
    conversation::{Exchange, locate},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location, Receipt, digest},
    submission,
    wait::Wait,
};
use crate::{
    launcher::session::{Group, Wire},
    operator::{Answer, Ask, Input, Registration},
};
use hirsel_cli_args::{DeployOption as O, Request};
use hirsel_core_ids::hex;
use std::path::{Path, PathBuf};

pub(super) struct Prepared {
    pub registration: Registration,
    pub input: Input,
    pub upload: Option<Upload>,
    pub source: Option<Source>,
    pub approvals: Approvals,
}
impl Inputs {
    pub fn open(&self, state: &Path, saved_digest: Option<&str>) -> Result<Prepared, Failure> {
        let declaration = config::group(
            &self.manifest,
            self.member.as_deref(),
            state,
            &self.settings,
        )?;
        self.prepare(state, saved_digest, declaration)
    }

    pub(super) fn prepare(
        &self,
        state: &Path,
        saved_digest: Option<&str>,
        declaration: config::GroupPlan,
    ) -> Result<Prepared, Failure> {
        let mut registration = declaration.registration;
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
        if recipe.is_some() && self.source.is_some() {
            return Err(Failure::input(
                "source",
                "a Stack member declares its attested recipe",
            ));
        }
        let (source_dir, operand, code) = if let Some(recipe) = recipe {
            let code = match &self.code {
                Some(path) => path.clone(),
                None => hirsel_pkg::user_config::compiler_store()
                    .map_err(Failure::io)?
                    .join("code-store"),
            };
            (None, Some(recipe), Some(code))
        } else {
            if self.code.is_some() {
                return Err(Failure::input(
                    "code-store",
                    "a code store requires an attested recipe",
                ));
            }
            match &self.source {
                Some(root) => (Some(root.clone()), self.package.as_deref(), None),
                None => (self.manifest.parent().map(Path::to_owned), Some("."), None),
            }
        };
        let (input, upload, source, approvals) = submission(
            source_dir,
            operand,
            code,
            declaration.approvals,
            state,
            saved_digest,
        )
        .map_err(|e| Failure::input("input", e))?;
        if let Some(source) = &source {
            if source.manifest_digest != Some(declaration.manifest_digest) {
                return Err(Failure::input(
                    "manifest",
                    "package declaration changed during capture",
                ));
            }
            registration.packages.extend_from_slice(&source.roots);
            registration.packages.sort_unstable();
            registration.packages.dedup();
        }
        if let Some(u) = &upload {
            use hirsel_core_ir::release_recipe::GrantKind;
            if u.recipe.launch.target != hirsel_core_driver::host::HOST_TARGET.triple() {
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
            if let Some(why) = approvals.check(&u.recipe) {
                return Err(Failure::input(
                    "grants",
                    why.split("; pass --grant").next().unwrap_or(&why),
                ));
            }
            if registration.record.is_some()
                && let Some(why) =
                    hirsel_core_driver::reachability::foreign_recording_refusal(&u.recipe)
            {
                return Err(Failure::input("recording", why));
            }
        }
        Ok(Prepared {
            registration,
            input,
            upload,
            source,
            approvals,
        })
    }
}
pub(crate) fn deploy(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = "submit";
    if let Err(error) = submit(req, &mut env) {
        let usage = error.field == Some("manifest");
        env.fail(error);
        if usage {
            return env.render_usage_error(json);
        }
    }
    env.render(json)
}
fn submit(req: Request<O>, env: &mut Envelope<'_>) -> Result<(), Failure> {
    let (mut context, mut name, mut request, mut wait) = (None, None, None, None);
    let rollback = if req.command.name == "rollback" {
        Some(
            req.positional
                .as_deref()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    Failure::input("activation", "select an activation as a decimal u64")
                })?,
        )
    } else {
        None
    };
    let mut inputs = Inputs {
        package: if rollback.is_none() {
            req.positional
        } else {
            None
        },
        rollback,
        source: None,
        manifest: PathBuf::new(),
        member: None,
        settings: Vec::new(),
        recipe: None,
        code: None,
    };
    let mut plan = false;
    for o in req.options {
        let abs = |v: String| std::path::absolute(v).map_err(Failure::io);
        match o {
            O::Json => (),
            O::Plan => plan = true,
            O::Wait(w) => wait = Some(Wait::start(w)?),
            O::Context(v) => context = Some(v),
            O::GroupName(v) => name = Some(v),
            O::RequestId(v) => request = Some(v),
            O::Recipe(v) => inputs.recipe = Some(v),
            O::CodeStore(v) => inputs.code = Some(abs(v)?),
            O::Setting(v) => inputs.settings.push(v),
            O::SourceDir(v) => inputs.source = Some(abs(v)?),
        }
    }
    if inputs.source.is_some() && (inputs.recipe.is_some() || inputs.code.is_some()) {
        return Err(Failure::input(
            "input",
            "choose DIR [--source ROOT] or --recipe R [--code-store DIR]",
        ));
    }
    let package_dir = Path::new(inputs.package.as_deref().unwrap_or("."));
    let directory = if let Some(root) = &inputs.source {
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
        root.join(package_dir)
    } else {
        std::path::absolute(package_dir).map_err(Failure::io)?
    };
    inputs.manifest = directory.join("hirsel.hcfg");
    if !inputs.manifest.try_exists().map_err(Failure::io)? {
        return Err(Failure::input(
            "manifest",
            "deploy requires hirsel.hcfg in the selected directory. See https://github.com/hirsel-lang/hirsel/blob/main/docs/FIRST-DAY.md#deploy-a-place",
        ));
    }
    env.contract = if plan {
        "plan"
    } else if wait.is_some() {
        "wait"
    } else {
        "submit"
    };
    let d = super::request_id(request).map_err(|e| Failure::input("request-id", e))?;
    let declaration = config::Declaration::read(&inputs.manifest, &inputs.settings)?;
    if context.as_deref() == Some("dev") {
        return Err(Failure::input(
            "context",
            "the dev session does not admit live deployments",
        ));
    }
    let target = Target::resolve(context.as_deref())?;
    if declaration.is_stack() && rollback.is_none() {
        if name.is_some() || target.name().is_some() {
            return Err(Failure::input(
                "group",
                "a stack deployment requires a whole-host context and includes every root",
            ));
        }
        return super::stack::submit(inputs, declaration, &target, &d, plan, wait.as_ref(), env);
    }
    inputs.member =
        super::observe::selection(&target, name.as_deref())?.map(|(name, _)| name.to_owned());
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
        let (selected, incarnation) = super::observe::selection(&target, name.as_deref())?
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
                        "UnknownGroup",
                        "no matching group incarnation",
                    ));
                }
                Answer::Error(crate::operator::Class::UnknownActivation, _) => {
                    return Err(Failure::negative(
                        "UnknownActivation",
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
                std::io::ErrorKind::NotFound => {
                    Failure::negative("ImageGone", "historical assembly is unavailable")
                }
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
    let state = target.state()?;
    let group = declaration
        .group(single, state)
        .map_err(|why| Failure::input("manifest", why))?;
    let prepared = inputs.prepare(
        state,
        prior.as_ref().map(|r| r.input_digest.as_str()),
        group,
    )?;
    let selected = name
        .as_deref()
        .or(Some(prepared.registration.name.as_str()));
    let (name, incarnation) = super::observe::selection(&target, selected)?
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
    target.check_group(&Group {
        name: subject.name.clone(),
        incarnation: subject.generation,
    })?;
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
        location: &loc,
        wait: wait.as_ref(),
        plan,
    }
    .run(&ask, env)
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
    let Approvals { foreign, exec } = approvals;
    let registration = Box::new(registration);
    let ask = if subject.predecessor.is_none() {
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
    };
    loc.save(&Receipt {
        id: loc.id.clone(),
        intent_digest: digest(&ask),
        input_digest,
        subject: pre,
        inputs,
    })?;
    Ok(ask)
}
