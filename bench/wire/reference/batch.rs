use crate::codec::{Coverage, Frame, Group, Row, Server, SlotCover};
use std::collections::BTreeMap;

pub(super) fn row_bytes(row: &Row) -> usize {
    2 + 4 + row.key.len() + 4 + row.value.as_ref().map_or(0, |v| 4 + v.len())
}

fn cover_bytes(cover: &SlotCover) -> usize {
    let bound = |b: &Option<Vec<u8>>| 4 + b.as_ref().map_or(0, |b| 4 + b.len());
    6 + match &cover.cover {
        Coverage::Opaque => 0,
        Coverage::Covered(spans, tail) => {
            8 + tail.map_or(0, |_| 8)
                + spans.iter().map(|s| bound(&s.lo) + bound(&s.hi)).sum::<usize>()
        }
    }
}

pub(super) fn group_bytes(group: &Group) -> usize {
    let (head, covers) = match group {
        Group::Complete(_, value, _, covers) => (20 + value.len(), covers),
        Group::Delta(_, value, _, events, covers) => (
            24 + value.as_ref().map_or(0, |v| 4 + v.len())
                + events.iter().map(|e| 8 + e.payload.len()).sum::<usize>(),
            covers,
        ),
    };
    head + group.rows().iter().map(row_bytes).sum::<usize>()
        + covers.iter().map(cover_bytes).sum::<usize>()
}

fn merge_covers(prior: &mut Vec<SlotCover>, newer: Vec<SlotCover>) {
    for cover in newer {
        prior.retain(|kept| kept.slot != cover.slot);
        prior.push(cover);
    }
    prior.sort_by_key(|cover| cover.slot);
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
                    (
                        Some(Group::Complete(_, value, rows, covers)),
                        Group::Delta(_, changed, newer, _, bounds),
                    ) => {
                        merge_rows(rows, newer);
                        merge_covers(covers, bounds);
                        if let Some(changed) = changed {
                            *value = changed;
                        }
                    }
                    (
                        Some(Group::Delta(_, value, rows, events, covers)),
                        Group::Delta(_, changed, newer, later, bounds),
                    ) => {
                        merge_rows(rows, newer);
                        merge_covers(covers, bounds);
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
