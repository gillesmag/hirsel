//! Save the complete revision before sending a child intent to the host.
use super::{
    config::Declaration,
    context::Target,
    conversation::{Exchange, locate},
    decision::{self, DeployApprove},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location},
    submit::save_intent,
    wait::Wait,
};
use crate::{
    launcher::session::Wire,
    operator::{Answer, Ask, StackPlan, StackRoot},
};
use hirsel_core_ids::hex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

#[allow(clippy::too_many_arguments)]
pub(super) fn submit(
    inputs: Inputs,
    declaration: Declaration,
    target: &Target,
    request: &[u8],
    plan: bool,
    approve: Option<&DeployApprove>,
    wait: Option<&Wait>,
    env: &mut Envelope<'_>,
) -> Result<(), Failure> {
    let authority = target.authority()?;
    let bounds = target.bounds(authority, wait.map(|w| w.observer))?;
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
                "TrustedAuthorRequired",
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
        let begin = ask.encode();
        roots.push(StackRoot {
            intent_digest: Sha256::digest(&begin).to_vec(),
            begin,
            dependencies,
            job,
        });
        children.push((name.to_owned(), id, loc, ask, prepared.upload));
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
    env.target = json!(target);
    env.operation = json!({"kind":"stack","request_id":hex::encode(request)});
    env.outcome["effect"] = json!("possible");
    eprintln!("stack request {}", hex::encode(request));
    let digest = match target.query(authority, &Ask::StackSave(revision), wait)? {
        Answer::AlreadyAt {
            recipe,
            desired_digest,
        } => {
            let desired_hex = hex::encode(&desired_digest);
            let recipe_hex = hex::encode(&recipe);
            let mut results = Vec::with_capacity(children.len());
            for (name, _, loc, ask, _) in children {
                let member_recipe = match &ask {
                    Ask::Begin(_, _, crate::operator::BeginInput::Attested(r, _), ..)
                    | Ask::Begin(_, _, crate::operator::BeginInput::Publication(r), ..) => {
                        hex::encode(r)
                    }
                    _ => recipe_hex.clone(),
                };
                env.text.push(format!(
                    "{name}: already at recipe {member_recipe} (desired_digest {desired_hex})"
                ));
                results.push(json!({
                    "group": name,
                    "operation": loc.id,
                    "outcome": {"kind": "AlreadyAt", "effect": "none"},
                    "result": {
                        "already_at": true,
                        "recipe": member_recipe,
                        "desired_digest": desired_hex,
                    },
                }));
            }
            env.exit = 0;
            env.outcome = json!({"kind": "AlreadyAt", "effect": "none"});
            env.result = json!({
                "already_at": true,
                "desired_digest": desired_hex,
                "recipe": (!recipe.is_empty()).then_some(recipe_hex),
                "roots": results,
            });
            return Ok(());
        }
        Answer::StackSaved(hash) if hash.len() == 32 => hash,
        Answer::Error(c, v) => return Err(Failure::authority(c, v)),
        _ => return Err(Failure::damaged("expected stack revision digest")),
    };
    env.operation["revision"] = json!(hex::encode(&digest));
    let status = match target.query(authority, &Ask::StackStatus(digest.clone()), wait)? {
        Answer::StackStatus(hash, true, rows) if hash == digest && rows.len() == children.len() => {
            rows
        }
        Answer::Error(c, v) => return Err(Failure::authority(c, v)),
        _ => return Err(Failure::damaged("expected the current stack revision")),
    };
    let mut results = Vec::new();
    for ((_, id, loc, ask, upload), row) in children.into_iter().zip(status) {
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
                wait,
                approve,
                &mut child,
            )?;
        }
        env.exit = match (env.exit, child.exit) {
            (1, _) | (_, 1) => 1,
            (n, m) => n.max(m),
        };
        if child.outcome["kind"] == "AlreadyAt" {
            for line in &child.text {
                env.text.push(format!("{}: {line}", row.name));
            }
        }
        env.next.extend(child.next);
        results.push(json!({"group":row.name,"operation":loc.id,"outcome":child.outcome,"result":child.result}));
    }
    let all_already_at = !results.is_empty()
        && results
            .iter()
            .all(|row| row["outcome"]["kind"] == "AlreadyAt");
    env.result = json!({"desired_digest":desired,"revision":hex::encode(&digest),"roots":results});
    if all_already_at {
        env.result["already_at"] = json!(true);
        env.outcome = json!({"kind":"AlreadyAt","effect":"none"});
    } else {
        env.outcome = json!({"kind":"StackSaved","effect":"catalog"});
    }
    Ok(())
}
