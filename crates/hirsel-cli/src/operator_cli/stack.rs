//! Save the complete revision before sending a child intent to the host.
use super::{
    Approvals, Upload,
    config::Declaration,
    context::Target,
    conversation::{Exchange, locate},
    decision::{self, DeployApprove},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location, Receipt, digest},
    submit::save_intent,
    wait::Wait,
};
use crate::{
    launcher::session::Wire,
    operator::{
        Answer, Ask, Disposal, Input, StackDependency, StackPlan, StackRollbackAction, StackRoot,
    },
};
use hirsel_core_ids::hex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Refuse a stack revision whose StackSave frame exceeds the operator frame. A live
/// deploy runs it before it sends anything, and `--plan --offline` runs it on the same
/// revision, so the plan reports the refusal the deploy would meet.
pub(super) fn fits_frame(revision: &StackPlan) -> Result<(), Failure> {
    let ask = Ask::Pinned(0, 0, Ask::StackSave(revision.clone()).encode());
    let object = format!(
        "the StackSave of stack `{}` ({} roots)",
        revision.name,
        revision.roots.len()
    );
    crate::operator::fits_frame(&object, ask.encode().len()).map_err(Failure::io)
}

/// The StackRoot that carries `begin`.
pub(super) fn stack_root(begin: &Ask, dependencies: Vec<StackDependency>, job: bool) -> StackRoot {
    let begin = begin.encode();
    StackRoot {
        intent_digest: Sha256::digest(&begin).to_vec(),
        begin,
        dependencies,
        job,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn submit(
    inputs: Inputs,
    declaration: Declaration,
    target: &Target,
    request: &[u8],
    plan: bool,
    approve: Option<&DeployApprove>,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let authority = target.authority()?;
    let bounds = target.bounds(authority, wait.map(Wait::observer))?;
    let mut children = Vec::new();
    let mut roots = Vec::new();
    let mut desired = None;
    let mut first_root = None;
    let mut prepared_roots = Vec::new();
    for name in declaration.members() {
        let group = declaration
            .group(name, Path::new(&bounds.state))
            .map_err(|why| Failure::input("manifest", why))?;
        let job = group.job;
        if !job && first_root.is_none() {
            first_root = Some(name.to_owned());
        }
        desired = Some(hex::encode(&group.desired_digest));
        let dependencies = group.dependencies.clone();
        let mut hasher = Sha256::new();
        hasher.update(b"hirsel.stack.child.v1");
        hasher.update(request);
        hasher.update(name);
        let id = hasher.finalize()[..16].to_vec();
        let loc = Location::new(authority, &id)?;
        let prior = loc.read()?;
        let mut inputs = inputs.clone();
        inputs.member = Some(name.into());
        let prepared = inputs.prepare(
            &bounds,
            prior.as_ref().map(|r| r.input_digest.as_str()),
            group,
        )?;
        prepared_roots.push((name, prior, inputs, prepared, loc, id, dependencies, job));
    }
    for (name, prior, inputs, prepared, loc, id, dependencies, job) in prepared_roots {
        let subject = match prior {
            Some(r) => r.precondition()?,
            None => match target.query(authority, &Ask::ObserveGroup(name.into()), wait)? {
                Answer::Precondition(p) if p.name == name => p,
                Answer::Error(c, v) => return Err(Failure::authority(c, v)),
                _ => return Err(Failure::damaged("expected matching group precondition")),
            },
        };
        if subject.predecessor.is_none()
            && prepared.upload.is_some()
            && !prepared.registration.trusted
        {
            return Err(Failure::needs_flag(
                super::finite::RefusalCode::TrustedAuthorRequired,
                "creating a group from an attested recipe requires --set deploy.trusted=true",
            ));
        }
        let ask = save_intent(
            &loc,
            &id,
            subject,
            inputs,
            prepared.registration,
            prepared.input,
            prepared.approvals,
            plan,
        )?;
        roots.push(stack_root(&ask, dependencies, job));
        children.push((
            name.to_owned(),
            id,
            loc,
            ask,
            prepared.upload,
            prepared.assets,
        ));
    }
    let revision = StackPlan {
        name: declaration
            .stack_name
            .or(first_root)
            .ok_or_else(|| Failure::input("manifest", "missing stack root"))?,
        previous: declaration.previous,
        parallel: roots.len() as u64,
        roots,
    };
    env.set_target(json!(target));
    env.set_operation(json!({"kind":"stack","request_id":hex::encode(request)}));
    fits_frame(&revision)?;
    env.outcome.effect = super::finite::Effect::Possible;
    eprintln!("stack request {}", hex::encode(request));
    let digest = match target.query(authority, &Ask::StackSave(revision), wait)? {
        Answer::AlreadyAt {
            recipe,
            desired_digest,
        } => {
            let desired_hex = hex::encode(&desired_digest);
            let recipe_hex = hex::encode(&recipe);
            let mut results = Vec::with_capacity(children.len());
            for (name, _, loc, ask, _, _) in children {
                let member_recipe = match &ask {
                    Ask::Begin(_, _, crate::operator::BeginInput::Attested(r), ..)
                    | Ask::Begin(_, _, crate::operator::BeginInput::Publication(r), ..) => {
                        hex::encode(r)
                    }
                    _ => recipe_hex.clone(),
                };
                env.text
                    .push(format!("{name}: already at recipe {member_recipe}"));
                results.push(json!({
                    "group": name,
                    "operation": loc.id,
                    "outcome": {"kind": "AlreadyAt", "effect": "none"},
                    "result": {
                        "already_at": true,
                        "recipe": member_recipe,
                    },
                }));
            }
            env.exit = 0;
            env.exit_class = super::finite::ExitClass::Ok;
            env.error = None;
            env.set_outcome("AlreadyAt", super::finite::Effect::None);
            env.set_result(json!({
                "already_at": true,
                "desired_digest": desired_hex,
                "recipe": (!recipe.is_empty()).then_some(recipe_hex),
                "roots": results,
            }));
            return Ok(());
        }
        Answer::StackSaved(hash) if hash.len() == 32 => hash,
        Answer::Error(c, v) => {
            // The host refused the revision before saving or starting any root.
            env.outcome.effect = super::finite::Effect::None;
            return Err(Failure::authority(c, v));
        }
        _ => return Err(Failure::damaged("expected stack revision digest")),
    };
    env.operation_mut()["revision"] = json!(hex::encode(&digest));
    let status = match target.query(authority, &Ask::StackStatus(digest.clone()), wait)? {
        Answer::StackStatus(hash, true, rows) if hash == digest && rows.len() == children.len() => {
            rows
        }
        Answer::Error(c, v) => return Err(Failure::authority(c, v)),
        _ => return Err(Failure::damaged("expected the current stack revision")),
    };
    let mut results = Vec::new();
    for ((_, id, loc, ask, upload, assets), row) in children.into_iter().zip(status) {
        if row.request != id || row.intent_digest != Sha256::digest(ask.encode()).as_slice() {
            return Err(Failure::damaged(
                "stack receipt differs from the saved intent",
            ));
        }
        loc.announce()?;
        if !row.blocked.is_empty() && row.phase.is_none() {
            results.push(json!({"group":row.name,"operation":loc.id,"blocked":row.blocked.iter().map(|d|&d.group).collect::<Vec<_>>()}));
            if !plan {
                env.exit = 75;
            }
            continue;
        }
        let mut child = Envelope::read("deploy");
        locate(&mut child, target, &loc, authority, &id);
        Exchange {
            target,
            authority,
            d: &id,
            upload: upload.as_ref(),
            source: None,
            assets: assets.as_ref(),
            location: &loc,
            wait,
            plan,
        }
        .run(&ask, &mut child)?;
        if let Some(approve) = approve {
            decision::auto_approve(
                target,
                authority,
                &id,
                &loc,
                upload.as_ref(),
                None,
                assets.as_ref(),
                wait,
                approve,
                &mut child,
            )?;
        }
        env.exit = match (env.exit, child.exit) {
            (1, _) | (_, 1) => 1,
            (n, m) => n.max(m),
        };
        if child.outcome.kind == "AlreadyAt" {
            for line in &child.text {
                env.text.push(format!("{}: {line}", row.name));
            }
        }
        env.diagnostics.extend(child.inner.diagnostics);
        env.next.extend(child.inner.next);
        results.push(json!({"group":row.name,"operation":loc.id,"outcome":child.inner.outcome,"result":child.inner.result}));
    }
    env.set_result(
        json!({"desired_digest":desired,"revision":hex::encode(&digest),"roots":results}),
    );
    env.set_outcome("StackSaved", super::finite::Effect::Committed);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rollback(
    revision_hex: &str,
    target: &Target,
    request: &[u8],
    plan: bool,
    approve: Option<&DeployApprove>,
    wait: Option<&Wait>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    let rev_digest = hex::decode(revision_hex)
        .filter(|b| b.len() == 32)
        .ok_or_else(|| {
            Failure::input(
                "revision",
                "stack revision must be 64 hexadecimal characters",
            )
        })?;
    let authority = target.authority()?;
    let rb_plan = match target.query(authority, &Ask::StackRollback(rev_digest), wait)? {
        Answer::StackRollback(plan) => plan,
        Answer::Error(c, v) => return Err(Failure::authority(c, v)),
        _ => return Err(Failure::damaged("expected stack rollback plan")),
    };
    let rev_out = hex::encode(&rb_plan.revision);
    env.set_target(json!(target));
    env.set_operation(json!({
        "kind": "stack_rollback",
        "request_id": hex::encode(request),
        "rolled_back_revision": rev_out,
    }));
    env.outcome.effect = super::finite::Effect::Possible;

    let mut cached_bounds: Option<crate::operator::Bounds> = None;
    let total = rb_plan.roots.len();
    let mut results: Vec<Option<serde_json::Value>> = vec![None; total];
    let mut stack_roots = Vec::new();
    let mut release_children = Vec::new();
    let mut retire_children = Vec::new();

    for (idx, root_entry) in rb_plan.roots.into_iter().enumerate() {
        let name = root_entry.name;
        match root_entry.action {
            StackRollbackAction::RollbackUnchanged(reason) => {
                env.text.push(format!("{name}: unchanged ({reason})"));
                results[idx] = Some(json!({
                    "group": name,
                    "action": "unchanged",
                    "job": root_entry.job,
                    "reason": reason,
                    "outcome": {"kind": "AlreadyAt", "effect": "none"},
                    "result": {"already_at": true},
                }));
            }
            StackRollbackAction::RollbackRelease(
                subject,
                registration,
                activation,
                root_assembly,
                recipe,
            ) => {
                let mut hasher = Sha256::new();
                hasher.update(b"hirsel.stack.rollback.v1");
                hasher.update(request);
                hasher.update(&name);
                let id = hasher.finalize()[..16].to_vec();
                let loc = Location::new(authority, &id)?;
                let (input, upload) = if recipe.len() == 32 {
                    (Input::Publication(recipe), None)
                } else {
                    if cached_bounds.is_none() {
                        cached_bounds = Some(target.bounds(authority, wait.map(Wait::observer))?);
                    }
                    let bounds = cached_bounds.as_ref().expect("bounds initialized");
                    let root_hash = hirsel_core_ids::ContentHash(
                        root_assembly
                            .try_into()
                            .map_err(|_| Failure::damaged("invalid assembly identity"))?,
                    );
                    let state = target.state()?;
                    let records =
                        crate::launcher::objects::Records::read_only(&state.join("objects"))
                            .map_err(Failure::io)?;
                    let record = records.assembly(root_hash).map_err(|e| match e.kind() {
                        std::io::ErrorKind::NotFound => Failure::negative(
                            super::finite::RefusalCode::ImageGone,
                            "historical assembly is unavailable",
                        ),
                        _ => Failure::io(e),
                    })?;
                    let upload = Upload::open(
                        Some(&record.recipe.to_string()),
                        Some(state.join("code")),
                        bounds,
                    )
                    .map_err(|e| Failure::input("input", e))?;
                    let input = Input::Attested(upload.root.0.to_vec());
                    (input, Some(upload))
                };
                let inputs = Inputs {
                    rollback: Some(activation),
                    member: Some(name.clone()),
                    ..Inputs::default()
                };
                let ask = save_intent(
                    &loc,
                    &id,
                    subject,
                    inputs,
                    *registration,
                    input,
                    Approvals {
                        foreign: Vec::new(),
                        exec: Vec::new(),
                    },
                    plan,
                )?;
                stack_roots.push(stack_root(&ask, Vec::new(), false));
                release_children.push((idx, name, activation, id, loc, ask, upload));
            }
            StackRollbackAction::RollbackRetire(subject) => {
                let mut hasher = Sha256::new();
                hasher.update(b"hirsel.stack.rollback.v1");
                hasher.update(request);
                hasher.update(&name);
                let id = hasher.finalize()[..16].to_vec();
                let loc = Location::new(authority, &id)?;
                let input_digest = digest(&Input::Publication(subject.assembly.clone()));
                let precondition = hex::encode(&subject.encode());
                let ask = Ask::Retire(id.clone(), subject, Disposal::Keep);
                loc.save(&Receipt {
                    id: loc.id.clone(),
                    intent_digest: digest(&ask),
                    input_digest,
                    subject: precondition,
                    inputs: Inputs {
                        member: Some(name.clone()),
                        ..Inputs::default()
                    },
                })?;
                retire_children.push((idx, name, id, loc, ask));
            }
        }
    }

    if release_children.is_empty() && retire_children.is_empty() {
        env.exit = 0;
        env.exit_class = super::finite::ExitClass::Ok;
        env.error = None;
        env.set_outcome("AlreadyAt", super::finite::Effect::None);
        env.set_result(json!({
            "already_at": true,
            "stack": rb_plan.stack,
            "rolled_back_revision": rev_out,
            "is_current": rb_plan.is_current,
            "roots": results.into_iter().flatten().collect::<Vec<_>>(),
        }));
        return Ok(());
    }

    eprintln!("stack rollback request {}", hex::encode(request));
    let mut new_revision_hex: Option<String> = None;

    if !stack_roots.is_empty() {
        let revision = StackPlan {
            name: rb_plan.stack.clone(),
            previous: Some(rb_plan.current_head),
            parallel: stack_roots.len() as u64,
            roots: stack_roots,
        };
        fits_frame(&revision)?;
        let saved = match target.query(authority, &Ask::StackSave(revision), wait)? {
            Answer::AlreadyAt {
                recipe,
                desired_digest,
            } => {
                let desired_hex = hex::encode(&desired_digest);
                let recipe_hex = hex::encode(&recipe);
                for (idx, name, activation, _, loc, _, _) in &release_children {
                    env.text.push(format!(
                        "{name}: already at activation {activation} (desired_digest {desired_hex})"
                    ));
                    results[*idx] = Some(json!({
                        "group": name,
                        "action": "rollback",
                        "target_activation": activation,
                        "operation": loc.id,
                        "outcome": {"kind": "AlreadyAt", "effect": "none"},
                        "result": {
                            "already_at": true,
                            "recipe": recipe_hex,
                            "desired_digest": desired_hex,
                        },
                    }));
                }
                None
            }
            Answer::StackSaved(hash) if hash.len() == 32 => Some(hash),
            Answer::Error(c, v) => {
                // The rollback's children are only queued; a refused StackSave started none.
                env.outcome.effect = super::finite::Effect::None;
                return Err(Failure::authority(c, v));
            }
            _ => return Err(Failure::damaged("expected stack revision digest")),
        };
        if let Some(new_digest) = saved {
            let new_hex = hex::encode(&new_digest);
            env.operation_mut()["revision"] = json!(&new_hex);
            new_revision_hex = Some(new_hex);
            let status =
                match target.query(authority, &Ask::StackStatus(new_digest.clone()), wait)? {
                    Answer::StackStatus(hash, true, rows)
                        if hash == new_digest && rows.len() == release_children.len() =>
                    {
                        rows
                    }
                    Answer::Error(c, v) => return Err(Failure::authority(c, v)),
                    _ => return Err(Failure::damaged("expected the current stack revision")),
                };
            for ((idx, name, activation, id, loc, ask, upload), row) in
                release_children.into_iter().zip(status)
            {
                if row.request != id || row.intent_digest != Sha256::digest(ask.encode()).as_slice()
                {
                    return Err(Failure::damaged(
                        "stack receipt differs from the saved intent",
                    ));
                }
                loc.announce()?;
                if !row.blocked.is_empty() && row.phase.is_none() {
                    results[idx] = Some(json!({
                        "group": name,
                        "action": "rollback",
                        "target_activation": activation,
                        "operation": loc.id,
                        "blocked": row.blocked.iter().map(|d| &d.group).collect::<Vec<_>>(),
                    }));
                    if !plan {
                        env.exit = 75;
                    }
                    continue;
                }
                let mut child = Envelope::read("rollback");
                locate(&mut child, target, &loc, authority, &id);
                Exchange {
                    target,
                    authority,
                    d: &id,
                    upload: upload.as_ref(),
                    source: None,
                    assets: None,
                    location: &loc,
                    wait,
                    plan,
                }
                .run(&ask, &mut child)?;
                if let Some(approve) = approve {
                    decision::auto_approve(
                        target,
                        authority,
                        &id,
                        &loc,
                        upload.as_ref(),
                        None,
                        None,
                        wait,
                        approve,
                        &mut child,
                    )?;
                }
                env.exit = match (env.exit, child.exit) {
                    (1, _) | (_, 1) => 1,
                    (n, m) => n.max(m),
                };
                if child.outcome.kind == "AlreadyAt" {
                    for line in &child.text {
                        env.text.push(format!("{name}: {line}"));
                    }
                }
                env.diagnostics.extend(child.inner.diagnostics);
                env.next.extend(child.inner.next);
                results[idx] = Some(json!({
                    "group": name,
                    "action": "rollback",
                    "target_activation": activation,
                    "operation": loc.id,
                    "outcome": child.inner.outcome,
                    "result": child.inner.result,
                }));
            }
        }
    }

    for (idx, name, id, loc, ask) in retire_children {
        loc.announce()?;
        let mut child = Envelope::read("host retire");
        locate(&mut child, target, &loc, authority, &id);
        Exchange {
            target,
            authority,
            d: &id,
            upload: None,
            source: None,
            assets: None,
            location: &loc,
            wait,
            plan,
        }
        .run(&ask, &mut child)?;
        if let Some(approve) = approve {
            decision::auto_approve(
                target, authority, &id, &loc, None, None, None, wait, approve, &mut child,
            )?;
        }
        env.exit = match (env.exit, child.exit) {
            (1, _) | (_, 1) => 1,
            (n, m) => n.max(m),
        };
        env.diagnostics.extend(child.inner.diagnostics);
        env.next.extend(child.inner.next);
        results[idx] = Some(json!({
            "group": name,
            "action": "retire",
            "operation": loc.id,
            "outcome": child.inner.outcome,
            "result": child.inner.result,
        }));
    }

    let flat_results: Vec<serde_json::Value> = results.into_iter().flatten().collect();
    let all_already_at = !flat_results.is_empty()
        && flat_results
            .iter()
            .all(|row| row["outcome"]["kind"] == "AlreadyAt");
    env.set_result(json!({
        "stack": rb_plan.stack,
        "rolled_back_revision": rev_out,
        "is_current": rb_plan.is_current,
        "revision": new_revision_hex,
        "roots": flat_results,
    }));
    if all_already_at {
        env.result_mut()["already_at"] = json!(true);
        env.set_outcome("AlreadyAt", super::finite::Effect::None);
    } else {
        env.set_outcome("StackSaved", super::finite::Effect::Committed);
    }
    Ok(())
}
