use super::{
    context::Target,
    finite::{Envelope, Failure},
    observe::selection,
};
use crate::operator::{Answer, Ask};
use hirsel_cli_args::{Request, TapeCaptureOption as O, wait_duration};
use serde_json::json;

pub(crate) fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read("tape capture");
    env.contract = "execute";
    if let Err(failure) = capture(req, &mut env) {
        env.fail(failure);
    }
    env.render(json)
}

fn capture(req: Request<O>, env: &mut Envelope<'_>) -> Result<(), Failure> {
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
    let (name, incarnation) = selection(&target, Some(group))?
        .ok_or_else(|| Failure::input("group", "expected NAME[@INCARNATION]"))?;
    env.target = json!({"kind":"host","authority":format!("{authority:032x}"),
        "group":name,"incarnation":incarnation.map(|value| value.to_string())});
    match target.exchange(
        authority,
        &Ask::TapeCapture(name.to_owned(), incarnation, duration_ms),
    )? {
        Answer::Error(class, detail) => Err(Failure::authority(class, detail)),
        _ => Err(Failure::damaged("expected a tape capture answer")),
    }
}
