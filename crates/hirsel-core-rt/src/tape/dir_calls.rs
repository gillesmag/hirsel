//! Home-stream operations on taken served Dir calls.
use super::*;
use format::{CallAction, CallObservation, CallResult, Observation, Phase};
use hirsel_core_ids::dir_port::DirOp;
use hirsel_rt_kernel::recording::group::Group;

#[derive(Clone, Copy)]
pub(crate) struct Recorded {
    group: Group,
    source: usize,
    call: u64,
    mount: u64,
}

pub(super) struct Held {
    call: u64,
    mount: u64,
    body: format::PortCall,
    settled: bool,
    staged: u64,
}

#[derive(Default)]
pub(super) struct DirCalls {
    recorded: BTreeMap<(usize, u64), u64>,
    replayed: BTreeMap<usize, Held>,
    next: usize,
}

pub(super) fn record_taken(live: &mut Live, mount: u64, source: Inner, out: &Out) {
    if out.written == Some(1) {
        live.takes
            .dir_calls
            .recorded
            .insert((source.provider.state.addr(), out.value), mount);
    }
}

pub(super) fn replay_taken(
    live: &mut Live,
    generation: u32,
    mount: u64,
    out: Out,
) -> Result<Outcome, Fault> {
    if !live.takes.dir_bindings.iter().any(|(dir, binding)| {
        dir.name == super::dir_grants::Name::Root && binding.ordinal as u64 == mount
    }) || out.status != Status::Ok
        || out.written != Some(1)
    {
        return Err(Fault::Corrupt);
    }
    let body = format::PortCall::from_payload(out.payload)?;
    let settled = body.words()[0] == DirOp::Released.word();
    let calls = &mut live.takes.dir_calls;
    let id = calls
        .next
        .checked_add(1)
        .filter(|n| u32::try_from(*n).is_ok())
        .ok_or(Fault::Corrupt)?;
    calls.next = id;
    calls.replayed.insert(
        id,
        Held {
            call: out.value,
            mount,
            body,
            settled,
            staged: 0,
        },
    );
    Ok(Outcome {
        value: handle(generation, id),
        written: 1,
        kind: 1,
        ..Outcome::default()
    })
}

#[expect(
    clippy::expect_used,
    reason = "a taped call belongs to the running Unit"
)]
pub(crate) fn replay_provider() -> Provider {
    tasks::provider_group()
        .expect("a taped call belongs to the running Unit")
        .cell()
        .provider
}

pub(crate) fn recorded(provider: &Provider, call: u64) -> Option<Recorded> {
    let group = tasks::provider_group()?;
    let source = provider.state.addr();
    let mount = group
        .with(|live| live.takes.dir_calls.recorded.get(&(source, call)).copied())
        .flatten()?;
    Some(Recorded {
        group,
        source,
        call,
        mount,
    })
}

impl Recorded {
    pub(crate) fn observe(self, action: CallAction, args: Args, result: CallResult) {
        let Self {
            group,
            source,
            call,
            mount,
        } = self;
        group.with(|live| {
            let observation = Observation::DirCall(CallObservation {
                mount,
                call,
                action,
                args,
                result,
            });
            live.observe(group.task, Phase::Issue, observation);
            if matches!(action, CallAction::Reply | CallAction::Drop) {
                live.takes.dir_calls.recorded.remove(&(source, call));
            }
        });
    }
}

fn owner(provider: &Provider, id: u64) -> Option<Group> {
    tasks::provider_group().filter(|group| {
        dispatch::owns(provider)
            && group.generation == generation_of(id)
            && group.cell().provider.state == provider.state
    })
}

pub(crate) fn word(provider: &Provider, id: u64, index: u64) -> Option<Outcome> {
    let group = owner(provider, id)?;
    Some(
        group
            .with(|live| {
                let held = live.takes.dir_calls.replayed.get(&ordinal_of(id))?;
                Some(Outcome {
                    value: held.body.words().get(index as usize).copied().unwrap_or(0),
                    ..Outcome::default()
                })
            })
            .flatten()
            .unwrap_or(REFUSED),
    )
}

#[expect(
    clippy::unwrap_used,
    reason = "a replayed call is held until its reply"
)]
pub(crate) fn payload(
    provider: &Provider,
    id: u64,
    args: Args,
    field: u64,
    use_field: impl FnOnce(&[u8]) -> Outcome,
) -> Option<Outcome> {
    let group = owner(provider, id)?;
    let outcome = group
        .with(|live| {
            let (key, result) = observed(live, group, id, CallAction::Payload, args)?;
            let held = live.takes.dir_calls.replayed.get_mut(&key).unwrap();
            if result == CallResult::Settled {
                held.settled = true;
                held.body.invalidate();
                return Some(Outcome::default());
            }
            if !held.settled && result == CallResult::Success(0) {
                Some(use_field(held.body.field(field)))
            } else {
                live.stop_replay(Fault::Corrupt);
                None
            }
        })
        .flatten();
    Some(outcome.unwrap_or(REFUSED))
}

#[expect(
    clippy::unwrap_used,
    reason = "a replayed call is held until its reply"
)]
pub(crate) fn fill(
    provider: &Provider,
    id: u64,
    own: (Provider, u64),
    bytes: &[u8],
) -> Option<Outcome> {
    let group = owner(provider, id)?;
    let outcome = group
        .with(|live| {
            let key = ordinal_of(id);
            let held = live.takes.dir_calls.replayed.get(&key)?;
            let matching = own.0.state == provider.state
                && own.1 == handle(group.generation, held.mount as usize);
            let args = fill_args(matching, bytes);
            let (_, result) = observed(live, group, id, CallAction::Fill, args)?;
            let held = live.takes.dir_calls.replayed.get_mut(&key).unwrap();
            let offered = crate::provide::dir_room(held.body.words()).saturating_sub(held.staged);
            let take = offered.min(bytes.len() as u64);
            match result {
                CallResult::Settled => {
                    if matching {
                        held.settled = true;
                        held.body.invalidate();
                    }
                    Some(Outcome::default())
                }
                CallResult::Success(value) if matching && !held.settled && value == take => {
                    held.staged += value;
                    Some(Outcome {
                        value,
                        ..Outcome::default()
                    })
                }
                CallResult::Capacity {
                    requested,
                    available,
                } if matching && !held.settled && requested == take => {
                    Some(capacity(requested, available))
                }
                _ => {
                    live.stop_replay(Fault::Corrupt);
                    None
                }
            }
        })
        .flatten();
    Some(outcome.unwrap_or(REFUSED))
}

pub(crate) fn same_mount(recorded: Recorded, own: (Provider, u64)) -> bool {
    own.0.state == recorded.group.cell().provider.state
        && own.1 == handle(recorded.group.generation, recorded.mount as usize)
}

pub(crate) fn fill_args(matching: bool, bytes: &[u8]) -> Args {
    Args::of_parts(&[
        &[u8::from(matching)],
        &(bytes.len() as u64).to_le_bytes(),
        bytes,
    ])
}

pub(crate) fn reply_args(matching: bool, tag: u64, words: [u64; 6]) -> Args {
    let mut bytes = vec![u8::from(matching)];
    for word in std::iter::once(tag).chain(words) {
        bytes.extend(word.to_le_bytes());
    }
    Args::of(&bytes)
}

#[expect(
    clippy::unwrap_used,
    reason = "a replayed call is held until its reply"
)]
pub(crate) fn reply(
    provider: &Provider,
    id: u64,
    own: (Provider, u64),
    tag: u64,
    words: [u64; 6],
) -> Option<Outcome> {
    let group = owner(provider, id)?;
    let outcome = group
        .with(|live| {
            let held = live.takes.dir_calls.replayed.get(&ordinal_of(id))?;
            let matching = own.0.state == provider.state
                && own.1 == handle(group.generation, held.mount as usize);
            let args = reply_args(matching, tag, words);
            let (key, result) = observed(live, group, id, CallAction::Reply, args)?;
            let held = live.takes.dir_calls.replayed.remove(&key).unwrap();
            let op = held.body.words()[0];
            let notice = op == DirOp::Released.word();
            let answers = if notice {
                tag == hirsel_core_ids::dir_port::reply::DONE
            } else {
                hirsel_core_ids::dir_port::answers(op, tag)
            };
            match result {
                CallResult::Settled => Some(Outcome {
                    value: 1,
                    ..Outcome::default()
                }),
                CallResult::Success(0) if matching && answers && (notice || !held.settled) => {
                    Some(Outcome::default())
                }
                CallResult::Failed if matching && (notice || !held.settled) => {
                    Some(Outcome::CANCELLED)
                }
                CallResult::Capacity {
                    requested,
                    available,
                } if matching && answers && !held.settled => Some(capacity(requested, available)),
                _ => {
                    live.stop_replay(Fault::Corrupt);
                    None
                }
            }
        })
        .flatten();
    Some(outcome.unwrap_or(REFUSED))
}

pub(super) fn close(live: &mut Live, id: u64, group: Group) -> Step {
    if let Some((key, _)) = observed(live, group, id, CallAction::Drop, Args::Literal(vec![])) {
        live.takes.dir_calls.replayed.remove(&key);
        done(Outcome::default())
    } else {
        done(REFUSED)
    }
}

fn capacity(requested: u64, available: u64) -> Outcome {
    Outcome {
        value: requested,
        written: available,
        error: IoError { tag: 1, code: 0 },
        ..Outcome::default()
    }
}

#[expect(clippy::unreachable, reason = "the observation matched its variant")]
fn observed(
    live: &mut Live,
    group: Group,
    id: u64,
    action: CallAction,
    args: Args,
) -> Option<(usize, CallResult)> {
    let key = ordinal_of(id);
    let Some(held) = live.takes.dir_calls.replayed.get(&key) else {
        live.stop_replay(Fault::Corrupt);
        return None;
    };
    let observation = Observation::DirCall(CallObservation {
        mount: held.mount,
        call: held.call,
        action,
        args,
        result: CallResult::Settled,
    });
    match live.observe(group.task, Phase::Issue, observation)? {
        Observation::DirCall(call) => Some((key, call.result)),
        _ => unreachable!("Dir call observation matched its variant"),
    }
}
