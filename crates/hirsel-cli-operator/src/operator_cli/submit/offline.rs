//! Offline deploy plans: resolve each member locally and render the plan without a host.
use super::*;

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
        "places": g.classes.iter().map(|class| super::super::preview::class_json(class, &g.tenant, &g.name, true)).collect::<Vec<_>>(),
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
    compiler: hirsel_core_ids::CompilerIdentity,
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
            let prepared = inputs.prepare_registration(
                TemplateAudit::Deploy(compiler),
                bounds,
                group,
                submission,
            )?;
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

pub(super) fn offline_plan(
    compiler: hirsel_core_ids::CompilerIdentity,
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
    let bounds = super::super::bounds::to_wire(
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
    env.set_outcome("Planned", super::super::finite::Effect::None);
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
            let (registration, input) = offline_resolve_member(
                compiler,
                &member_inputs,
                &bounds,
                group,
                &mut root,
                &mut env.text,
            )?;
            super::super::pitr::offline_retention_refusal(member, &registration)?;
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
                    stack_roots.push(super::super::stack::stack_root(
                        &ask,
                        stack_dependencies,
                        job,
                    ));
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
            super::super::stack::fits_frame(&crate::operator::StackPlan {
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
    inputs.member = super::super::observe::selection(selected)?.map(|(name, _)| name.to_owned());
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
    let (registration, _) = offline_resolve_member(
        compiler,
        &inputs,
        &bounds,
        group,
        &mut result,
        &mut env.text,
    )?;
    super::super::pitr::offline_retention_refusal(single, &registration)?;
    result["create"] = registration_json(&registration, spread.as_deref());
    env.set_result(result);
    Ok(())
}
