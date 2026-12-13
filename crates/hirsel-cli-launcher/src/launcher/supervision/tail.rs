use super::ChildSupervisor;
use crate::launcher::pack_host::Order;
use crate::launcher::session::{Child, Event, Role, TailOutcome};
use crate::launcher::spawn::ChildTelemetry;

impl ChildSupervisor {
    pub(in crate::launcher) fn tail_telemetry(
        &mut self,
        conn: u64,
        child: Child,
        cursor: Vec<u8>,
        max_bytes: u64,
    ) -> Option<Event> {
        if !matches!(child.role, Role::Serving(_)) {
            return Some(Event::TelemetryTailed(conn, TailOutcome::Stopped));
        }
        let Some(kept) = self.children.get(&child) else {
            return Some(Event::TelemetryTailed(conn, TailOutcome::Stopped));
        };
        let Some(process) = kept.process.as_ref() else {
            return Some(Event::TelemetryTailed(conn, TailOutcome::Stopped));
        };
        if let Some(running) = &process.child {
            if running.status.is_some() || running.process.exited() {
                return Some(Event::TelemetryTailed(conn, TailOutcome::Stopped));
            }
            let outcome = match &process.telemetry {
                Some(ChildTelemetry::Host { lease }) => {
                    match lease.peek(&cursor, max_bytes as usize) {
                        Ok(slice) => TailOutcome::Records {
                            cursor: slice.cursor,
                            gap: slice.gap,
                            records: slice.records,
                        },
                        Err(_) => TailOutcome::Unavailable,
                    }
                }
                _ => TailOutcome::Unavailable,
            };
            return Some(Event::TelemetryTailed(conn, outcome));
        }
        for pack in self.named_packs.values_mut() {
            if pack.serving.contains(&child) {
                pack.tailing.push((conn, child.clone()));
                pack.tell(&Order::Tail(conn, child, cursor, max_bytes));
                return None;
            }
        }
        Some(Event::TelemetryTailed(conn, TailOutcome::Stopped))
    }
}

pub(super) fn finish_pack_tail(
    tailing: &mut Vec<(u64, Child)>,
    conn: u64,
    outcome: TailOutcome,
    notices: &mut Vec<super::ChildNotice>,
) {
    if let Some(pos) = tailing.iter().position(|(id, _)| *id == conn) {
        tailing.remove(pos);
        notices.push(super::ChildNotice::Event(Event::TelemetryTailed(
            conn, outcome,
        )));
    }
}

pub(super) fn stop_pack_tails(
    tailing: &mut Vec<(u64, Child)>,
    child: Option<&Child>,
    notices: &mut Vec<super::ChildNotice>,
) {
    for (conn, _) in tailing.extract_if(.., |(_, c)| child.is_none_or(|target| c == target)) {
        notices.push(super::ChildNotice::Event(Event::TelemetryTailed(
            conn,
            TailOutcome::Stopped,
        )));
    }
}
