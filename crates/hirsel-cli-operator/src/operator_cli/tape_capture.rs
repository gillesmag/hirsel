use super::{
    context::Target,
    finite::{Envelope, Failure},
    observe::selection,
};
use crate::operator::{Answer, Ask};
use hirsel_cli_args::{Request, TapeCaptureOption as O, wait_duration};
use serde_json::json;
use std::io::Write;

pub fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read("tape capture");
    env.contract = super::finite::ContractMode::Execute;
    if let Err(failure) = capture(req, &mut env) {
        env.fail(failure);
    }
    env.render(json)
}

fn capture(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let mut context = None;
    let mut duration_ms = None;
    for option in req.options {
        match option {
            O::Context(value) => context = Some(value),
            O::CaptureFor(value) => {
                let duration = wait_duration(&value)
                    .ok()
                    .filter(|value| !value.is_zero())
                    .ok_or_else(|| {
                        Failure::input("for", "expected a positive duration in ms, s, m or h")
                    })?;
                duration_ms = Some(duration.as_millis() as u64);
            }
            O::Json => {}
        }
    }
    let duration_ms = duration_ms.ok_or_else(|| Failure::input("for", "supply --for DURATION"))?;
    let group = req
        .positional
        .as_deref()
        .ok_or_else(|| Failure::input("group", "expected NAME[@INCARNATION]"))?;
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    let (name, incarnation) = selection(Some(group))?
        .ok_or_else(|| Failure::input("group", "expected NAME[@INCARNATION]"))?;
    env.set_target(
        json!({"kind":"host","authority":format!("{authority:032x}"),
        "group":name,"incarnation":incarnation.map(|value| value.to_string())}),
    );
    let mut conn = target.open(authority, None)?;
    conn.set_read_timeout(None).map_err(Failure::io)?;
    let dir = std::env::current_dir().map_err(Failure::io)?;
    let mut staged = tempfile::NamedTempFile::new_in(&dir).map_err(Failure::io)?;
    target.send(
        &mut conn,
        authority,
        &Ask::TapeCapture(name.into(), incarnation, duration_ms),
    )?;
    let mut transfer = None;
    let mut offset = 0u64;
    loop {
        match conn
            .recv()
            .map_err(Failure::io)?
            .ok_or_else(Failure::disconnected)?
        {
            Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
            Answer::TapePart(id, at, part, last)
                if id.len() == 16
                    && at == offset
                    && transfer.as_ref().is_none_or(|expected| expected == &id)
                    && !part.is_empty() =>
            {
                if at == 0 && !part.starts_with(b"HTSEAL1\0") {
                    return Err(Failure::damaged("expected a sealed Run tape"));
                }
                staged.write_all(&part).map_err(Failure::io)?;
                offset = offset
                    .checked_add(part.len() as u64)
                    .ok_or_else(|| Failure::damaged("capture offset overflow"))?;
                if last {
                    let path = dir.join(format!(
                        "capture-{authority:032x}-{}.tape",
                        hirsel_core_ids::hex::encode(&id)
                    ));
                    let (_, staged) = staged.into_parts();
                    hirsel_durable_publish::durable_publish_new(&staged, &path)
                        .map_err(Failure::io)?;
                    staged.keep().map_err(|e| Failure::io(e.error))?;
                    env.set_result(json!({"path":path, "bytes":offset.to_string()}));
                    env.set_outcome("Sealed", super::finite::Effect::Committed);
                    return Ok(());
                }
                transfer = Some(id.clone());
                target.send(&mut conn, authority, &Ask::TapeNext(id, offset))?;
            }
            _ => return Err(Failure::damaged("unexpected capture part")),
        }
    }
}
