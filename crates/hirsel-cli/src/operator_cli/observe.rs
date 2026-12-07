//! Read a pinned catalog without requesting a start or making a store observation.
use super::{
    context::Target,
    finite::{Envelope, Failure},
    wait::Wait,
};
use crate::{
    launcher::session::Group,
    operator::{
        Answer, Ask, DeskPlan, Duty, EventPosition, Health, Lifecycle, OperationPhase, OwedCause,
        Owing, Workload,
    },
};
use hirsel_cli_args::{ObserveOption as O, Request};
use hirsel_core_ids::{ContentHash, hex};
use serde_json::{Value, json};
use std::io::{self, Write};

/// Built-in host groups whose canonical name carries its own `@<version>` suffix.
const BUILTIN_VERSIONED_GROUPS: &[&str] = &["certs@1"];

pub(super) fn selection(written: Option<&str>) -> Result<Option<(&str, Option<u64>)>, Failure> {
    let Some(written) = written else {
        return Ok(None);
    };
    let bad = || Failure::input("group", "expected NAME[@INCARNATION]");
    for &builtin in BUILTIN_VERSIONED_GROUPS {
        if let Some(rest) = written.strip_prefix(builtin) {
            if rest.is_empty() {
                return Ok(Some((builtin, None)));
            }
            if let Some(id) = rest.strip_prefix('@') {
                let incarnation = id.parse().map_err(|_| bad())?;
                return Ok(Some((builtin, Some(incarnation))));
            }
        }
    }
    let (name, incarnation) = match written.split_once('@') {
        Some((name, id)) => (name, Some(id.parse().map_err(|_| bad())?)),
        None => (written, None),
    };
    if name.is_empty() {
        return Err(bad());
    }
    Ok(Some((name, incarnation)))
}

fn answer(
    target: &Target,
    authority: u128,
    request: &Ask,
    wait: Option<&Wait>,
) -> Result<Answer, Failure> {
    match target.query(authority, request, wait)? {
        Answer::Error(class, detail) => Err(Failure::authority(class, detail)),
        answer => Ok(answer),
    }
}

fn health_name(health: Health) -> &'static str {
    match health {
        Health::Serving => "Serving",
        Health::Starting => "Installed",
        Health::Cold => "Cold",
        Health::Failed => "StartFailed",
        Health::Unknown => "Unknown",
    }
}

fn plan_name(plan: DeskPlan) -> &'static str {
    match plan {
        DeskPlan::Unread => "Unread",
        DeskPlan::Catalog => "Catalog",
        DeskPlan::Get => "Get",
        DeskPlan::Page => "Page",
        DeskPlan::Count => "Count",
        DeskPlan::Changes => "ChangesPage",
        DeskPlan::Stats => "Stats",
    }
}

fn phase_name(phase: OperationPhase) -> &'static str {
    match phase {
        OperationPhase::Input => "AwaitInput",
        OperationPhase::Admission => "Admitting",
        OperationPhase::Confirm => "AwaitConfirm",
        OperationPhase::Assembly => "Assembling",
        OperationPhase::Prepare => "Preparing",
        OperationPhase::Pending => "Pending",
        OperationPhase::Undecided => "Undecided",
        OperationPhase::Decision => "AwaitDecision",
        OperationPhase::Opening => "Opening",
        OperationPhase::Retiring => "Retiring",
        OperationPhase::Retired => "Retired",
        OperationPhase::Installed => "Installed",
        OperationPhase::Failed => "Failed",
    }
}

const FRESHNESS_MS: u64 = 5_000;

/// One owed duty (STORE-SPEC §1.16) as `ps`, `status` and `host show` print it.
fn owing_json(owing: &Owing) -> Value {
    let (duty, projector, store_id) = match &owing.duty {
        Duty::Reclaim => ("reclaim", None, None),
        Duty::Cut => ("cut", None, None),
        Duty::HeadPoll => ("head_poll", None, None),
        Duty::IndexBuild => ("index_build", None, None),
        Duty::Expiry => ("expiry", None, None),
        Duty::Retention => ("retention", None, None),
        Duty::Scrub => ("scrub", None, None),
        Duty::Projector(name) => ("projector", Some(name.as_str()), None),
        Duty::StreamRetire => ("stream_retire", None, None),
        Duty::StreamCheckpoint => ("stream_checkpoint", None, None),
        Duty::StreamRegister => ("stream_register", None, None),
        Duty::StreamSettle(id) => (
            "stream_settle",
            None,
            Some(format!("{:016x}{:016x}", id.hi, id.lo)),
        ),
    };
    let cause = match owing.cause {
        OwedCause::Permanent => "permanent",
        OwedCause::Transient => "transient",
        OwedCause::Capacity => "capacity",
        OwedCause::Corrupt => "corrupt",
        OwedCause::Refused => "refused",
    };
    let mut entry = json!({"duty":duty, "cause":cause, "for_ms":owing.for_ms.to_string()});
    if let Some(name) = projector {
        entry["projector"] = json!(name);
    }
    if let Some(id) = store_id {
        entry["store_id"] = json!(id);
    }
    entry
}

fn row_json(row: &Workload, authority: u128) -> Value {
    json!({
        "group": row.group.name, "incarnation": row.group.incarnation.to_string(),
        "source":"authority_catalog", "observed_at":row.observed_at.to_string(),
        "age_ms":row.age_ms.to_string(), "freshness_ms":FRESHNESS_MS.to_string(),
        "stale":row.age_ms > FRESHNESS_MS, "health":health_name(row.health),
        "activation":row.activation.to_string(), "assembly":hex::encode(&row.assembly),
        "generation":row.generation.map(|n| n.to_string()),
        "store_id":row.store_id.as_ref().map(|id| format!("{:016x}{:016x}", id.hi, id.lo)),
        "operation":row.operation.as_ref().map(|o| json!({
            "id":format!("host/{authority:032x}/{}", hex::encode(&o.request)),
            "phase":phase_name(o.phase)
        })),
        "class_rollouts":row.class_rollouts.iter().map(|class| json!({
            "param":class.param, "recipe":hex::encode(&class.recipe),
            "assembly":class.assembly.as_ref().map(|assembly| hex::encode(assembly)),
            "moved":class.moved, "pending":class.pending, "failed":class.failed
        })).collect::<Vec<_>>(),
        "template_failure":row.template_failure,
        "last_exit":row.last_exit.as_ref().map(|end| {
            use crate::launcher::session::Status;
            let status = match end.status {
                Status::Code(n) => json!({"code":n}),
                Status::Signal(n) => json!({"signal":n}),
                Status::Unconfirmed => json!("unconfirmed"),
            };
            json!({"generation":end.generation.to_string(), "status":status,
                "oom_kills":end.oom_kills.map(|n| n.to_string())})
        }),
        "rss":row.rss.as_ref().map(|sample| json!({
            "sampled_at":sample.sampled_at.to_string(), "bytes":sample.bytes.to_string()
        })),
        "owed":row.owed.iter().map(owing_json).collect::<Vec<_>>()
    })
}

pub(crate) fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    if req.command.name == "logs" {
        let mut output = hirsel_guard::output::stdout().lock();
        let mut stream = Stream {
            output: &mut output,
            subject: Value::Null,
            cursor: None,
            observed_at: None,
        };
        if let Err(failure) = observe(req, &mut env, Some(&mut stream)) {
            env.fail(failure.without_detail());
        }
        let terminal =
            hirsel_envelope::StreamRecord::terminal(stream.subject.clone(), &mut env.inner);
        for record in terminal {
            let _ = stream.write(record.kind, record.operation, record.payload);
        }
        return env.exit;
    }
    if let Err(failure) = observe(req, &mut env, None) {
        env.fail(failure);
    }
    env.render(json)
}

pub(crate) fn invalid_logs(duplicate: bool) -> i32 {
    let mut env = Envelope::read("logs");
    let failure = if duplicate {
        Failure::input("arguments", "duplicate option").without_detail()
    } else {
        Failure::input("arguments", "invalid lifecycle command arguments")
    };
    env.fail(failure);
    hirsel_cli_args::render::emit_stream_end(Value::Null, &mut env.inner)
}

fn observe(
    req: Request<O>,
    env: &mut Envelope,
    stream: Option<&mut Stream<'_>>,
) -> Result<(), Failure> {
    let (mut context, mut group, mut after) = (None, None, None);
    let (mut ready, mut follow) = (false, false);
    for option in req.options {
        match option {
            O::Context(value) => context = Some(value),
            O::GroupName(value) => group = Some(value),
            O::After(value) => after = Some(value),
            O::Ready => ready = true,
            O::Follow => follow = true,
            O::Json => (),
        }
    }
    if follow || ready {
        env.contract = super::finite::ContractMode::Wait;
    }
    if env.command == "host show" {
        return node(context.as_deref(), env);
    }
    if context.as_deref() == Some("dev") {
        if env.command != "status" || group.is_some() {
            return Err(Failure::input(
                "context",
                "use status [DIR] --context dev without --group",
            ));
        }
        return dev_status(req.positional, ready, env);
    }
    if req.positional.is_some() {
        return Err(Failure::input(
            "directory",
            "a directory requires --context dev",
        ));
    }
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    env.set_target(serde_json::to_value(&target).unwrap());
    let group = selection(group.as_deref())?;
    if env.command == "ps" && group.is_none() {
        return match answer(&target, authority, &Ask::Workloads(after), None)? {
            Answer::Workloads(rows, next) => {
                env.set_result(json!({"groups":rows.iter().map(|row| row_json(row, authority)).collect::<Vec<_>>(),"after":next}));
                Ok(())
            }
            _ => Err(Failure::damaged("expected workload page")),
        };
    }
    let (name, incarnation) = group.ok_or_else(|| Failure::input("group", "select a group"))?;
    if env.command == "ps" && after.is_some() {
        return Err(Failure::input(
            "after",
            "a group selection has a single page",
        ));
    }
    let Answer::Workload(row) = answer(
        &target,
        authority,
        &Ask::Workload(name.into(), incarnation),
        None,
    )?
    else {
        return Err(Failure::damaged("expected workload observation"));
    };
    if row.group.name != name || incarnation.is_some_and(|i| i != row.group.incarnation) {
        return Err(Failure::damaged("the observation names another group"));
    }
    env.target_mut()["group"] = json!(row.group.name);
    env.target_mut()["incarnation"] = json!(row.group.incarnation.to_string());
    let mut rendered = row_json(&row, authority);
    if env.command == "ps" {
        env.set_result(json!({"groups":[rendered],"after":null}));
        return Ok(());
    }
    if let Some(stream) = stream {
        return logs(
            &target,
            authority,
            row.group,
            after.as_deref(),
            follow,
            env,
            stream,
        );
    }
    rendered["recipe"] = recipe(&target, &row);
    env.set_result(rendered);
    if ready {
        use super::finite::RefusalCode;
        match row.health {
            Health::Serving if row.age_ms <= FRESHNESS_MS => (),
            Health::Cold | Health::Failed if row.age_ms <= FRESHNESS_MS => {
                let code = match row.health {
                    Health::Failed => RefusalCode::Failed,
                    _ => RefusalCode::Unready,
                };
                return Err(Failure::negative(
                    code,
                    &format!("serving evidence is negative ({})", health_name(row.health)),
                ));
            }
            _ => {
                return Err(Failure::blocked(
                    RefusalCode::Unready,
                    &format!(
                        "fresh serving evidence is unavailable ({})",
                        health_name(row.health)
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Read the host's node identity and place-slot ledger from the catalog.
fn node(context: Option<&str>, env: &mut Envelope) -> Result<(), Failure> {
    let target = Target::resolve(context)?;
    let authority = target.authority()?;
    env.set_target(serde_json::to_value(&target).unwrap());
    let Answer::Node(node) = answer(&target, authority, &Ask::Node, None)? else {
        return Err(Failure::damaged("expected node ledger"));
    };
    env.set_result(json!({
        "node":node.enrolled.map(|id| id.to_string()),
        "fleet_key":node.seed.as_ref().map(|seed| hex::encode(&seed.fleet_key)),
        "bucket":node.seed.as_ref().and_then(|seed| seed.bucket.as_ref()).map(|b| json!({
            "endpoint":b.endpoint,
            "aws_region":b.aws_region,
            "name":b.name,
            "prefix":b.prefix
        })),
        "incarnation":node.incarnation.to_string(),
        "link":node.link_identity_missing.then_some("LinkIdentityMissing"),
        "max_places":node.max_places,
        "places":node.places,
        "reserved":node.reserved,
        "free":node.max_places.saturating_sub(node.places.saturating_add(node.reserved)),
        "reservations":node.reservations.iter().map(|r| json!({
            "group":r.group,
            "generation":r.generation.to_string(),
            "capacity":r.capacity
        })).collect::<Vec<_>>(),
        "assignments":node.assignments.iter().map(|a| json!({
            "group":a.group,
            "place":a.place.to_string(),
            "incarnation":a.incarnation.to_string(),
            "generation":a.generation.to_string(),
            "current":a.incarnation == node.incarnation
        })).collect::<Vec<_>>(),
        "journal_ready":node.journal_ready,
        "stream_owed":node.stream_owed.iter().map(owing_json).collect::<Vec<_>>(),
        "owed_count":node.owed_count
    }));
    Ok(())
}

fn recipe(target: &Target, row: &Workload) -> Value {
    let value = (|| {
        let state = target.state().ok()?;
        let assembly = ContentHash(row.assembly.as_slice().try_into().ok()?);
        let records = crate::launcher::objects::Records::read_only(&state.join("objects")).ok()?;
        Some(records.assembly(assembly).ok()?.recipe.to_string())
    })();
    json!(value)
}

fn dev_status(directory: Option<String>, ready: bool, env: &mut Envelope) -> Result<(), Failure> {
    crate::request::launch::dev::control::status(directory.as_deref(), ready, env)
}

struct Stream<'a> {
    output: &'a mut dyn Write,
    subject: Value,
    cursor: Option<String>,
    observed_at: Option<u64>,
}

impl Stream<'_> {
    fn write(
        &mut self,
        kind: hirsel_envelope::StreamKind,
        operation: Option<Value>,
        payload: Value,
    ) -> Result<(), Failure> {
        let record = hirsel_envelope::StreamRecord {
            v: hirsel_envelope::SCHEMA_VERSION,
            kind,
            subject: self.subject.clone(),
            operation,
            cursor: self.cursor.clone(),
            observed_at: self.observed_at.map(|v| v.to_string()),
            payload,
        };
        serde_json::to_writer(&mut self.output, &record).map_err(|_| {
            Failure::blocked(super::finite::RefusalCode::Interrupted, "output closed")
        })?;
        self.output
            .write_all(b"\n")
            .and_then(|()| self.output.flush())
            .map_err(|_| Failure::blocked(super::finite::RefusalCode::Interrupted, "output closed"))
    }
}

fn cursor(authority: u128, incarnation: u64, stream: u64, sequence: u64) -> String {
    format!("{authority:032x}{incarnation:016x}{stream:016x}{sequence:016x}")
}

fn position(raw: &str, authority: u128, incarnation: u64) -> Result<EventPosition, Failure> {
    let bad = || Failure::input("after", "cursor is invalid for this subject");
    if raw.len() != 80 {
        return Err(bad());
    }
    let bytes: [u8; 40] = hex::decode(raw)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(bad)?;
    if u128::from_be_bytes(bytes[..16].try_into().unwrap()) != authority
        || u64::from_be_bytes(bytes[16..24].try_into().unwrap()) != incarnation
    {
        return Err(bad());
    }
    Ok(EventPosition {
        stream: u64::from_be_bytes(bytes[24..32].try_into().unwrap()),
        sequence: u64::from_be_bytes(bytes[32..].try_into().unwrap()),
    })
}

fn logs(
    target: &Target,
    authority: u128,
    group: Group,
    after: Option<&str>,
    follow: bool,
    env: &mut Envelope,
    stream: &mut Stream<'_>,
) -> Result<(), Failure> {
    stream.subject = json!({"authority":format!("{authority:032x}"),"group":group.name,"incarnation":group.incarnation.to_string()});
    let mut after = after
        .map(|value| position(value, authority, group.incarnation))
        .transpose()?;
    let wait = follow.then(|| Wait::start(None)).transpose()?;
    loop {
        let reading = Ask::Events(
            Group {
                name: group.name.clone(),
                incarnation: group.incarnation,
            },
            after.clone(),
        );
        let Answer::Events(page) = answer(target, authority, &reading, wait.as_ref())? else {
            return Err(Failure::damaged("expected lifecycle event page"));
        };
        let at = |seq| cursor(authority, group.incarnation, page.stream, seq);
        stream.observed_at = Some(page.observed_at);
        if page.gap {
            let lost = after.ok_or_else(|| Failure::damaged("unsolicited lifecycle gap"))?;
            stream.cursor = Some(cursor(
                authority,
                group.incarnation,
                lost.stream,
                lost.sequence,
            ));
            stream.write(
                hirsel_envelope::StreamKind::Gap,
                None,
                json!({"last_known":stream.cursor,"oldest_available":at(page.oldest)}),
            )?;
            return Err(Failure::blocked(
                super::finite::RefusalCode::CursorGap,
                "refresh the lifecycle snapshot",
            ));
        }
        if after.is_none() {
            stream.cursor = Some(at(page
                .events
                .first()
                .map_or(page.through, |event| event.sequence - 1)));
            stream.write(
                hirsel_envelope::StreamKind::Snapshot,
                None,
                json!({"oldest":at(page.oldest),"through":at(page.through),"latest":at(page.latest),"pruned":page.oldest > 1}),
            )?;
        }
        for event in page.events {
            if event.incarnation != group.incarnation {
                return Err(Failure::damaged("event names a different group"));
            }
            stream.cursor = Some(at(event.sequence));
            stream.observed_at = Some(event.observed_at);
            // A desk read is the operator's: the record holds its collection, plan and
            // counts, and never a key, value or bound.
            let mut desk = Value::Null;
            let kind = match event.kind {
                Lifecycle::Ready => "Ready",
                Lifecycle::Stopped => "Stopped",
                Lifecycle::StartFailed => "StartFailed",
                Lifecycle::Installed => "Installed",
                Lifecycle::Operation(phase) => phase_name(phase),
                Lifecycle::Desk(read) => {
                    desk = json!({
                        "caller":"operator","collection":read.collection,
                        "plan":plan_name(read.plan),"pin":read.pin.to_string(),
                        "frames":read.frames.to_string(),"rows":read.rows.to_string(),
                        "read_bytes":read.read_bytes.to_string(),
                        "refused":read.refused.to_string()
                    });
                    "DeskRead"
                }
            };
            let operation = event.request.map(|d| {
                json!({
                    "authority":format!("{authority:032x}"),"request_id":hex::encode(&[d.first.to_le_bytes(), d.second.to_le_bytes()].concat())
                })
            });
            stream.write(
                hirsel_envelope::StreamKind::Event,
                operation,
                json!({
                    "kind":kind,"activation":event.activation.map(|n| n.to_string()),
                    "generation":event.generation.map(|n| n.to_string()),"desk":desk
                }),
            )?;
        }
        stream.cursor = Some(at(page.through));
        stream.observed_at = Some(page.observed_at);
        env.set_result(json!({"cursor":stream.cursor, "truncated":page.through < page.latest}));
        let Some(wait) = &wait else { return Ok(()) };
        after = Some(EventPosition {
            stream: page.stream,
            sequence: page.through,
        });
        if page.through == page.latest {
            wait.poll()?;
        }
    }
}

/// The catalog snapshot of a served group's store, taken by its serving place at its
/// Store's head (operator Ask 22), from the workstation's default host context, as
/// `hirsel check --against live[:GROUP]` plans against it. `written` names the group,
/// or the context's pinned group when absent. Returns the group the host answered for
/// and the snapshot's codec bytes.
pub(crate) fn live_snapshot(written: Option<&str>) -> Result<(Group, Vec<u8>), Failure> {
    let target = Target::resolve(None)?;
    let authority = target.authority()?;
    let (name, incarnation) = selection(written)?
        .ok_or_else(|| Failure::input("against", "name the group: live:GROUP"))?;
    match answer(&target, authority, &Ask::Snapshot(name.into()), None)? {
        Answer::Snapshot(group, bytes) => {
            if group.name != name || incarnation.is_some_and(|wanted| wanted != group.incarnation) {
                return Err(Failure::input(
                    "against",
                    format!(
                        "{name} serves incarnation {}, not the one named",
                        group.incarnation
                    ),
                ));
            }
            Ok((group, bytes))
        }
        other => Err(Failure::damaged(format!(
            "unexpected snapshot reply {other:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_parses_regular_and_builtin_versioned_groups() {
        assert_eq!(selection(None).unwrap(), None);
        assert_eq!(selection(Some("web")).unwrap(), Some(("web", None)));
        assert_eq!(selection(Some("web@3")).unwrap(), Some(("web", Some(3))));
        assert_eq!(selection(Some("certs@1")).unwrap(), Some(("certs@1", None)));
        assert_eq!(
            selection(Some("certs@1@1")).unwrap(),
            Some(("certs@1", Some(1)))
        );
        assert_eq!(
            selection(Some("certs@1@42")).unwrap(),
            Some(("certs@1", Some(42)))
        );
        assert_eq!(
            selection(Some("certs@10")).unwrap(),
            Some(("certs", Some(10)))
        );

        for invalid in [
            "",
            "@1",
            "web@",
            "web@abc",
            "web@1@2",
            "certs@1@",
            "certs@1@abc",
            "certs@1@2@3",
        ] {
            let err = selection(Some(invalid)).unwrap_err();
            assert_eq!(err.field(), Some("group"), "{invalid:?}");
        }
    }
}
