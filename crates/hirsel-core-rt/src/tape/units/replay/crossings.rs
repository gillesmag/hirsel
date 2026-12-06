//! The crossing frames that activate served Dir transport during replay.
use super::*;
use hirsel_rt_kernel::recording::units::ReplayedSend;

/// A replayed `UNIT_SPAWN` with its arguments, or why this build does not
/// replay it: checked as a provider issue is. The helper's handle takes its
/// ordinal, and the helper starts nothing: its stream replays as its own
/// unit. A delivered stream the tape does not hold is that child's verdict
/// `Truncated at 0`, unless the unit replays alone; the spawner goes on.
#[unsafe(export_name = "hirsel_rt_replay_spawn")]
#[expect(
    clippy::unwrap_used,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
pub(crate) fn spawn(group: Option<Group>, key: usize, args: Result<Vec<u8>, &'static str>) {
    let mut mounts = Vec::new();
    replaying(group, |live| {
        let (args, snapshot_mounts) = match args {
            Ok(args) => (Args::of_parts(&[&args]), helper::spawn_mounts(&args)),
            Err(why) => return live.refuse_replay(why),
        };
        let task = group.map_or(0, |g| g.task);
        let Some(value) = live.checked(task, op::UNIT_SPAWN, 0, &args) else {
            return;
        };
        mounts = snapshot_mounts;
        let ordinal = live.unit_object();
        live.takes.helpers.insert(key, ordinal);
        let rep = live.replayer.as_mut().unwrap();
        let index = rep.spawns;
        rep.spawns += 1;
        if rep.alone {
            return;
        }
        let held = u32::try_from(value).is_ok_and(|s| rep.streams.contains_key(&s));
        if held || live.replay_abort.is_none() {
            return;
        }
        // The missing stream's verdict names the child, at its position 0.
        let child = format!("{}.{index}", rep.unit);
        let line = format_verdict(Fault::Truncated(0), 0, &child);
        super::super::verdicts::unstarted(&child, line);
    });
    dir_grants::mounts::crossed(group, &mounts);
}

/// A replayed send's `CONN_SEND` or `CONN_TRY_SEND`, checked as an issue
/// with the item its client sends: its recorded outcome (`OP`) or waiting id
/// (`ISSUE`), or None once the replay has ended. The send delivers nothing;
/// the receiving unit takes the item from its own `TAKE`.
#[unsafe(export_name = "hirsel_rt_replay_send")]
#[expect(
    clippy::unwrap_used,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
pub(crate) fn send(
    group: Option<Group>,
    op: u8,
    item: Result<(u64, Vec<u8>), &'static str>,
) -> Option<ReplayedSend> {
    let mut mounts = Vec::new();
    let replayed = replaying(group, |live| {
        let (object, value) = match item {
            Ok(item) => item,
            Err(why) => {
                live.refuse_replay(why);
                return None;
            }
        };
        let canonical = format::Value::decode(&value)
            .map(|v| {
                mounts = v.dir_mounts();
                v.canonical()
            })
            .unwrap_or_default();
        let task = group.map_or(0, |g| g.task);
        let args = Args::of_parts(&[&canonical]);
        if op == op::CONN_SEND
            && matches!(
                live.replayer.as_mut().unwrap().peek(),
                Ok(Frame::Issue { .. })
            )
        {
            let position = live.checked_issue(task, op, object, &args)?;
            live.takes.next_replay_send = live.takes.next_replay_send.wrapping_add(1).max(1);
            let id = live.takes.next_replay_send;
            live.takes.replay_sends.insert(position, (id, canonical));
            return Some(ReplayedSend::Waiting(id));
        }
        live.checked(task, op, object, &args)
            .map(ReplayedSend::Immediate)
    })
    .flatten();
    if replayed.is_some() {
        dir_grants::mounts::crossed(group, &mounts);
    }
    replayed
}
