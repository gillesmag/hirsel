//! A pinned operator exchange owns uploads and exact display confirmation until the host
//! can continue without its client. A deadline only detaches this observer.
use super::{
    CHUNK, Pump, Source, Upload,
    context::Target,
    finite::{Envelope, Failure},
    receipt, state_json,
    wait::Wait,
};
use crate::launcher::session::{Attempt, Wire};
use crate::operator::{Answer, Ask, DeployPlan, Forward, FrontChallenge, Needed, Pause, Phase};
use hirsel_core_driver::code_admission::{ObjectKind, read_stored_recipe};
use hirsel_core_ids::{ContentHash, hex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    sync::{Arc, Mutex},
};

pub(super) struct Exchange<'a> {
    pub target: &'a Target,
    pub authority: u128,
    pub d: &'a [u8],
    pub upload: Option<&'a Upload>,
    pub source: Option<&'a Source>,
    pub assets: Option<&'a super::assets::AssetBundle>,
    pub location: &'a receipt::Location,
    pub wait: Option<&'a Wait>,
    pub plan: bool,
}

pub(super) fn plan_json(p: &DeployPlan, hash: &[u8]) -> Value {
    let create=p.create.as_ref().map(|g| json!({
        "name":g.name,"tenant":g.tenant,"listen":g.listen,
        "trusted":g.trusted,"memory_bytes":g.memory.map(|v|v.to_string()),"args":g.args,
        "package_roots":g.packages.iter().map(|v|hex::encode(v)).collect::<Vec<_>>(),
        "recording":g.record.as_ref().map(|r|json!({"retention_seconds":r.retention_s.to_string()})),
        "places":g.classes.iter().map(|class| super::preview::class_json(class, &g.tenant, &g.name, false)).collect::<Vec<_>>(),
        "fronts":g.fronts.iter().map(|front| {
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
        "pitr_days":g.pitr_days,
        "assets": g.assets.as_ref().map(|a| json!({"roots": a.roots, "files": a.files.len()})),
    }));
    let mut facts = super::decision_json(&p.facts);
    let sizing = p.facts.sizing.as_ref().and_then(|review| {
        crate::sizing::read(&review.evidence)
            .ok()
            .map(|proof| proof.json)
    });
    let entries = p
        .entries
        .as_ref()
        .map(|v| {
            super::preview_json(&crate::operator::Preview {
                entries: v.clone(),
                ..Default::default()
            })["entries"]
                .clone()
        })
        .unwrap_or(Value::Null);
    if p.entries.is_none() {
        facts["triggers"] = Value::Null;
    }
    json!({"domain":p.domain,"authority":format!("{:016x}{:016x}",p.authority.hi,p.authority.lo),"request":hex::encode(&p.request),"plan_digest":hex::encode(hash),"desired_digest":p.desired_digest.as_deref().map(hex::encode),"intent_digest":hex::encode(&p.intent_digest),"input_digest":hex::encode(&p.input_digest),"recovery":p.recovery.as_ref().map(|r| super::adopt::evidence(r, &p.subject.name)),
        "subject":{"name":p.subject.name,"generation":p.subject.generation.to_string(),"predecessor":p.subject.predecessor.map(|v|v.to_string()),"assembly":hex::encode(&p.subject.assembly),"store_id":p.subject.store_id.as_ref().map(|v|format!("{:016x}{:016x}",v.hi,v.lo)),"policy_digest":hex::encode(&p.subject.policy_digest)},
        "incarnation":p.incarnation.map(|i|i.to_string()),"create":create,"facts":facts,"entries":entries,"sizing":sizing})
}

pub(super) fn validate(
    plan: &DeployPlan,
    hash: &[u8],
    authority: u128,
    d: &[u8],
) -> Result<(), Failure> {
    if plan.request != d
        || plan.domain
            != match plan.facts.stage {
                crate::operator::DecisionStage::Retirement(_) => "hirsel.host.retire.plan.v1",
                _ => "hirsel.host.deploy.plan.v2",
            }
        || (u128::from(plan.authority.hi) << 64 | u128::from(plan.authority.lo)) != authority
        || Sha256::digest(plan.encode()).as_slice() != hash
    {
        return Err(Failure::damaged("invalid plan identity or digest"));
    }
    if let Some(review) = &plan.facts.sizing {
        let proof = crate::sizing::read(&review.evidence).map_err(Failure::damaged)?;
        if review.complete != (proof.json["status"] == "fit") {
            return Err(Failure::damaged("invalid sizing proof completeness"));
        }
    }
    Ok(())
}
pub(super) fn current(
    target: &Target,
    authority: u128,
    d: &[u8],
    wait: Option<&Wait>,
) -> Result<(DeployPlan, Vec<u8>), Failure> {
    match target.query(authority, &Ask::Plan(d.to_vec()), wait)? {
        Answer::Plan(plan, hash) => {
            validate(&plan, &hash, authority, d)?;
            Ok((plan, hash))
        }
        Answer::Error(c, v) => Err(Failure::authority(c, v)),
        Answer::State(..) => Err(Failure::input(
            "operation",
            "operation has no outstanding decision",
        )),
        _ => Err(Failure::damaged("expected a held plan")),
    }
}
impl Exchange<'_> {
    pub fn run(&self, ask: &Ask, env: &mut Envelope) -> Result<(), Failure> {
        use super::finite::{Effect, Outcome, RefusalCode, next_op_decide, next_op_get};
        if let Some(w) = self.wait {
            w.remaining()?;
        }
        let mut reader = self
            .target
            .open(self.authority, self.wait.map(Wait::observer))?;
        if self.wait.is_none() {
            reader.set_read_timeout(None).map_err(Failure::io)?;
        }
        let out = Arc::new(Mutex::new(reader.try_clone().map_err(Failure::io)?));
        if !self.plan {
            env.outcome.effect = Effect::Possible;
        }
        self.target.send(&mut reader, self.authority, ask)?;
        env.operation_mut()["evidence"] = json!("local_only");
        let mut pump: Option<(Attempt, Pump)> = None;
        let mut template_upload: Option<(Attempt, Upload)> = None;
        let mut blobs = Vec::new();
        let mut asset_blobs = Vec::new();
        let result = (|| loop {
            let ans = reader
                .recv()
                .map_err(Failure::io)?
                .ok_or_else(Failure::disconnected)?;
            let progress = match &ans {
                Answer::Display(id, ..) | Answer::Need(id, ..) | Answer::State(id, ..) => {
                    id == self.d
                }
                _ => false,
            };
            if progress
                && let Some(wait) = self.wait
                && let Some(observer) = wait.progress()?
            {
                reader.observe(observer).map_err(Failure::io)?;
                out.lock().unwrap().observe(observer).map_err(Failure::io)?;
            }
            match ans {
                Answer::Error(c, v) => {
                    env.outcome.effect = Effect::None;
                    return Err(Failure::authority(c, v));
                }
                Answer::AlreadyAt {
                    recipe,
                    desired_digest,
                } => {
                    let recipe_hex = hex::encode(&recipe);
                    let desired_hex = hex::encode(&desired_digest);
                    env.operation_mut()["evidence"] = json!("authority_catalog");
                    env.set_result(json!({
                        "already_at": true,
                        "recipe": recipe_hex,
                        "desired_digest": desired_hex,
                    }));
                    env.text = vec![format!(
                        "already at recipe {recipe_hex} (desired_digest {desired_hex})"
                    )];
                    env.exit = 0;
                    env.exit_class = super::finite::ExitClass::Ok;
                    env.error = None;
                    env.set_outcome("AlreadyAt", Effect::None);
                    return Ok(());
                }
                Answer::Plan(p, h) => {
                    validate(&p, &h, self.authority, self.d)?;
                    env.set_result(plan_json(&p, &h));
                    env.fail(Failure::input(
                        "plan_digest",
                        "the host returned a changed plan",
                    ));
                    env.set_outcome("PlanChanged", Effect::None);
                    return Ok(());
                }
                Answer::Display(id, a, root, text) if id == self.d => {
                    if !self.location.display_approved(&root, &text)? {
                        return Err(Failure::damaged("display differs from the approved plan"));
                    }
                    let mut err = hirsel_guard::output::stderr().lock();
                    err.write_all(text.as_bytes())
                        .and_then(|()| err.flush())
                        .map_err(Failure::io)?;
                    out.lock()
                        .unwrap()
                        .send(&Ask::Confirm(
                            id,
                            a,
                            Sha256::digest(text.as_bytes()).to_vec(),
                        ))
                        .map_err(Failure::io)?;
                }
                Answer::Need(id, a, keys, last) if id == self.d => {
                    if keys
                        .first()
                        .is_some_and(|k| matches!(k, Needed::AssetBlob(_)))
                    {
                        for k in keys {
                            let Needed::AssetBlob(h) = k else {
                                return Err(Failure::damaged("expected asset blobs"));
                            };
                            asset_blobs.push(h);
                        }
                        if last {
                            let bundle = self.assets.ok_or_else(|| {
                                Failure::blocked(
                                    RefusalCode::InputRequired,
                                    "resume the original asset upload",
                                )
                            })?;
                            let wanted = std::mem::take(&mut asset_blobs);
                            let mut conn = out.lock().unwrap();
                            bundle.stream_to(&wanted, |chunk| {
                                conn.send(&Ask::Data(id.clone(), a, chunk))
                                    .map_err(Failure::io)
                            })?;
                            conn.send(&Ask::End(id, a)).map_err(Failure::io)?;
                        }
                    } else if keys.first().is_some_and(|k| matches!(k, Needed::Recipe(_))) {
                        let [Needed::Recipe(hash)] = keys.as_slice() else {
                            return Err(Failure::damaged("expected a single recipe key"));
                        };
                        if !last {
                            return Err(Failure::damaged("expected final recipe need"));
                        }
                        if let Some((_, active)) = pump.take() {
                            let _ = active.stop();
                        }
                        template_upload = None;
                        let hash = *hash;
                        let root = ContentHash(hash);
                        let raw = match self.upload {
                            Some(upload) => match upload.store.open(ObjectKind::Recipe, root) {
                                Ok(file) => {
                                    let limit = upload.limits.recipe_bytes as u64;
                                    let mut bytes = Vec::new();
                                    file.take(limit.saturating_add(1))
                                        .read_to_end(&mut bytes)
                                        .map_err(Failure::io)?;
                                    if bytes.len() as u64 > limit {
                                        return Err(Failure::input(
                                            "recipe",
                                            format!(
                                                "recipe {} exceeds the host recipe limit",
                                                hex::encode(&hash)
                                            ),
                                        ));
                                    }
                                    let recipe =
                                        read_stored_recipe(&upload.store, root, &upload.limits)
                                            .map_err(|e| {
                                                Failure::input(
                                                    "recipe",
                                                    format!("recipe {}: {e}", hex::encode(&hash)),
                                                )
                                            })?;
                                    template_upload = Some((
                                        a,
                                        Upload {
                                            store: upload.store.clone(),
                                            root,
                                            recipe,
                                            limits: upload.limits,
                                        },
                                    ));
                                    Some(bytes)
                                }
                                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                                Err(err) => {
                                    return Err(Failure::input(
                                        "recipe",
                                        format!("recipe {}: {err}", hex::encode(&hash)),
                                    ));
                                }
                            },
                            None => None,
                        };
                        let mut conn = out.lock().unwrap();
                        if let Some(bytes) = raw {
                            for chunk in bytes.chunks(CHUNK) {
                                conn.send(&Ask::Data(id.clone(), a, chunk.to_vec()))
                                    .map_err(Failure::io)?;
                            }
                        }
                        conn.send(&Ask::End(id, a)).map_err(Failure::io)?;
                    } else if self.source.is_some()
                        || keys.first().is_some_and(|k| matches!(k, Needed::Blob(_)))
                        || self.upload.is_none() && keys.is_empty()
                    {
                        for k in keys {
                            let Needed::Blob(h) = k else {
                                return Err(Failure::damaged("expected source blobs"));
                            };
                            blobs.push(h);
                        }
                        if last && !blobs.is_empty() {
                            let src = self.source.ok_or_else(|| {
                                Failure::blocked(
                                    RefusalCode::InputRequired,
                                    "resume the original source upload",
                                )
                            })?;
                            let bytes = src.stream(&blobs).map_err(Failure::damaged)?;
                            blobs.clear();
                            let mut conn = out.lock().unwrap();
                            for chunk in bytes.chunks(CHUNK) {
                                conn.send(&Ask::Data(id.clone(), a, chunk.to_vec()))
                                    .map_err(Failure::io)?;
                            }
                            conn.send(&Ask::End(id, a)).map_err(Failure::io)?;
                        }
                    } else {
                        let keys = keys
                            .into_iter()
                            .map(|k| match k {
                                Needed::Object(k) => Ok(k),
                                _ => Err(Failure::damaged("expected code objects")),
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        if pump.as_ref().is_some_and(|(pa, _)| *pa != a) {
                            if let Some((_, active)) = pump.take() {
                                let _ = active.stop();
                            }
                        }
                        if pump.is_none() {
                            let upload = template_upload
                                .as_ref()
                                .filter(|(ta, _)| *ta == a)
                                .map(|(_, u)| u)
                                .or(self.upload)
                                .ok_or_else(|| {
                                    Failure::blocked(
                                        RefusalCode::InputRequired,
                                        "resume the original recipe upload",
                                    )
                                })?;
                            pump = Some((
                                a,
                                Pump::start(upload, &id, a, out.clone()).map_err(Failure::io)?,
                            ));
                        }
                        pump.as_mut()
                            .unwrap()
                            .1
                            .need(keys, last)
                            .map_err(Failure::io)?;
                    }
                }
                Answer::State(id, principal, g, input, phase) if id == self.d => {
                    env.target_mut()["group"] = json!(g.name);
                    env.target_mut()["incarnation"] = json!(g.incarnation.to_string());
                    env.operation_mut()["evidence"] = json!("authority_catalog");
                    let state = state_json(&id, &principal, &g, &phase);
                    let phase_label = state["phase"].as_str().map(str::to_owned);
                    env.set_result(state);
                    let op_id = env
                        .operation
                        .as_ref()
                        .and_then(|o| o["id"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    let (kind, effect, failure) = match phase {
                        Phase::AwaitInput(_)
                            if matches!(input, crate::operator::Input::Attested(..)) =>
                        {
                            if self.upload.is_none() {
                                return Err(Failure::blocked(
                                    RefusalCode::InputRequired,
                                    "resume the original recipe upload",
                                ));
                            }
                            continue;
                        }
                        Phase::AwaitDecision(_) => {
                            let (p, h) = current(self.target, self.authority, &id, self.wait)?;
                            let principal = env.result_mut()["principal"].take();
                            let mut plan_val = plan_json(&p, &h);
                            plan_val["principal"] = principal;
                            env.set_result(plan_val);
                            env.text = super::grants_text(&p.facts.grants);
                            if let Some(review) = &p.facts.sizing {
                                let proof = crate::sizing::read(&review.evidence)
                                    .map_err(Failure::damaged)?;
                                env.text.extend(proof.lines);
                            }
                            env.next
                                .push(next_op_decide(op_id.clone(), Some(hex::encode(&h))));
                            if p.facts
                                .sizing
                                .as_ref()
                                .is_some_and(|review| !review.complete)
                            {
                                env.next.clear();
                                (
                                    "SizingRequires",
                                    Effect::None,
                                    Some(Failure::decision_required(
                                        "deployment requires sizing evidence before decision",
                                    )),
                                )
                            } else if self.plan {
                                ("Planned", Effect::None, None)
                            } else {
                                (
                                    "AwaitDecision",
                                    Effect::None,
                                    Some(Failure::decision_required(
                                        "deployment awaits operator decision",
                                    )),
                                )
                            }
                        }
                        Phase::Installed(_, _, r) if matches!(r.pause, Pause::StartFailed(_)) => (
                            "Failed",
                            Effect::Committed,
                            Some(Failure::negative(
                                RefusalCode::Failed,
                                "installed workload failed to start",
                            )),
                        ),
                        Phase::Retired => ("Completed", Effect::Retired, None),
                        Phase::AwaitStore(_) if self.wait.is_none() => {
                            ("Accepted", Effect::Possible, None)
                        }
                        Phase::Retiring if self.wait.is_none() => {
                            env.next.push(next_op_get(op_id));
                            ("Accepted", Effect::Retiring, None)
                        }
                        Phase::Installed(..) => ("Completed", Effect::Committed, None),
                        Phase::Failed(_, detail, _) => (
                            "Failed",
                            Effect::None,
                            Some(Failure::negative(RefusalCode::Failed, &detail)),
                        ),
                        Phase::Undecided(..) => (
                            "Undecided",
                            Effect::Possible,
                            Some(Failure::blocked(
                                RefusalCode::Unavailable,
                                "operation outcome is undecided",
                            )),
                        ),
                        Phase::Assembling(_) | Phase::Preparing(_) | Phase::Pending(..)
                            if self.wait.is_none() && !self.plan =>
                        {
                            env.next.push(next_op_get(op_id));
                            ("Accepted", Effect::Possible, None)
                        }
                        _ => continue,
                    };
                    if let Some(failure) = failure {
                        env.fail(failure);
                    } else {
                        env.exit = 0;
                        env.exit_class = super::finite::ExitClass::Ok;
                        env.error = None;
                    }
                    env.outcome = Outcome {
                        kind: kind.into(),
                        effect,
                        phase: phase_label,
                    };
                    return Ok(());
                }
                _ => return Err(Failure::damaged("unexpected reply or different operation")),
            }
        })();
        reader.shutdown();
        if let Some((_, pump)) = pump {
            let _ = pump.stop();
        }
        result
    }
}
pub(super) fn locate(
    env: &mut Envelope,
    target: &Target,
    loc: &receipt::Location,
    authority: u128,
    d: &[u8],
) {
    env.set_target(json!(target));
    env.set_operation(json!({"kind":"host","authority":format!("{authority:032x}"),"request_id":hex::encode(d),"id":loc.id,"evidence":"local_only"}));
}
