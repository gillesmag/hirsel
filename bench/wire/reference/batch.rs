use crate::codec::{Frame, Group, Row, Server};
use std::collections::BTreeMap;

pub(super) fn row_bytes(row: &Row) -> usize {
    2 + 4 + row.key.len() + 4 + row.value.as_ref().map_or(0, |v| 4 + v.len())
}

pub(super) fn group_bytes(group: &Group) -> usize {
    let head = match group {
        Group::Complete(_, value, _) => 16 + value.len(),
        Group::Delta(_, value, _, events) => {
            20 + value.as_ref().map_or(0, |v| 4 + v.len())
                + events.iter().map(|e| 8 + e.payload.len()).sum::<usize>()
        }
    };
    head + group.rows().iter().map(row_bytes).sum::<usize>()
}

fn merge_rows(prior: &mut Vec<Row>, newer: Vec<Row>) {
    let mut rows: BTreeMap<(u16, Vec<u8>), Row> = std::mem::take(prior)
        .into_iter()
        .map(|row| ((row.slot, row.key.clone()), row))
        .collect();
    for row in newer {
        rows.insert((row.slot, row.key.clone()), row);
    }
    *prior = rows.into_values().collect();
}

pub(super) fn coalesce(old: Frame, new: Frame) -> Option<Frame> {
    match (old, new) {
        (
            Frame::Batch(_, _, _, groups, mut done, ..),
            Frame::Batch(version, _, _, newer, outcomes, ..),
        ) => {
            // One group per subscription: a Complete replaces what is pending, and a Delta
            // folds into it, so a pending Complete stays one whole image.
            let mut kept: BTreeMap<u32, Group> = BTreeMap::new();
            for group in groups.into_iter().chain(newer) {
                match (kept.get_mut(&group.sub()), group) {
                    (Some(Group::Complete(_, value, rows)), Group::Delta(_, changed, newer, _)) => {
                        merge_rows(rows, newer);
                        if let Some(changed) = changed {
                            *value = changed;
                        }
                    }
                    (
                        Some(Group::Delta(_, value, rows, events)),
                        Group::Delta(_, changed, newer, later),
                    ) => {
                        merge_rows(rows, newer);
                        if changed.is_some() {
                            *value = changed;
                        }
                        events.extend(later);
                    }
                    (_, group) => {
                        kept.insert(group.sub(), group);
                    }
                }
            }
            done.extend(outcomes);
            Some(Frame::Batch(
                version,
                Server::Holder,
                0,
                kept.into_values().collect(),
                done,
                vec![],
                vec![],
                None,
                None,
            ))
        }
        (Frame::Reset(_, _, _, mut done, ..), Frame::Batch(version, _, _, _, outcomes, ..)) => {
            done.extend(outcomes);
            Some(Frame::Reset(
                version,
                Server::Holder,
                0,
                done,
                vec![],
                vec![],
            ))
        }
        (
            Frame::Batch(_, _, _, _, mut done, ..) | Frame::Reset(_, _, _, mut done, ..),
            Frame::Reset(version, _, _, outcomes, ..),
        ) => {
            done.extend(outcomes);
            Some(Frame::Reset(
                version,
                Server::Holder,
                0,
                done,
                vec![],
                vec![],
            ))
        }
        // Control output cannot be coalesced. Closing preserves the bounded queue contract.
        _ => None,
    }
}
