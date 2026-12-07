use super::{
    context::Target,
    conversation::{Exchange, locate},
    finite::{Envelope, Failure},
    receipt::{Inputs, Location, Receipt, digest},
};
use crate::{
    launcher::session::Wire,
    operator::{Answer, Ask, Disposal, Input},
};
use hirsel_cli_args::{Request, RetireOption as O};

pub(crate) fn run(req: Request<O>) -> i32 {
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read("host retire");
    env.contract = super::finite::ContractMode::Plan;
    if let Err(failure) = propose(req, &mut env) {
        env.fail(failure)
    }
    env.render(json)
}
fn propose(req: Request<O>, env: &mut Envelope) -> Result<(), Failure> {
    let (mut context, mut name, mut request) = (None, None, None);
    let mut disposal = Disposal::Keep;
    for o in req.options {
        match o {
            O::Json | O::Plan => (),
            O::DeleteStore => disposal = Disposal::Delete,
            O::Context(v) => context = Some(v),
            O::GroupName(v) => name = Some(v),
            O::RequestId(v) => request = Some(v),
        }
    }
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    let Some((group, Some(incarnation))) = super::observe::selection(name.as_deref())? else {
        return Err(Failure::input(
            "group",
            "select NAME@INCARNATION or a context pinned to an incarnation",
        ));
    };
    let id = super::request_id(request).map_err(|e| Failure::input("request-id", e))?;
    let loc = Location::new(authority, &id)?;
    locate(env, &target, &loc, authority, &id);
    let subject = if let Some(saved) = loc.read()? {
        saved.precondition()?
    } else {
        match target.query(authority, &Ask::ObserveGroup(group.into()), None)? {
            Answer::Precondition(p) => p,
            Answer::Error(c, detail) => return Err(Failure::authority(c, detail)),
            _ => return Err(Failure::damaged("expected a group precondition")),
        }
    };
    if subject.name != group || subject.generation != incarnation || subject.predecessor.is_none() {
        return Err(Failure::input(
            "incarnation",
            "the selected incarnation is absent",
        ));
    }
    let input_digest = digest(&Input::Publication(subject.assembly.clone()));
    let precondition = hirsel_core_ids::hex::encode(&subject.encode());
    let ask = Ask::Retire(id.clone(), subject, disposal);
    loc.save(&Receipt {
        id: loc.id.clone(),
        intent_digest: digest(&ask),
        input_digest,
        subject: precondition,
        inputs: Inputs::default(),
    })?;
    loc.announce()?;
    Exchange {
        target: &target,
        authority,
        d: &id,
        upload: None,
        source: None,
        assets: None,
        location: &loc,
        wait: None,
        plan: true,
    }
    .run(&ask, env)
}
