//! Pair successful byte-scope entries with their exits in the local CFG.
use crate::{
    BlockId, Body, Inst, Terminator,
    ir::{for_each_successor, terminator_successors},
};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// Instruction indices of matched exits whose region passes `permits`.
///
/// The successful branch must test the admission result directly. We walk the
/// region up to its first exits, including instruction failures and raises.
/// Entry from outside the region, escape without an exit, and nested byte
/// scopes all invalidate the proof for this entry.
pub fn matched_exits(body: &Body, permits: impl Fn(&Inst) -> bool) -> BTreeSet<usize> {
    let mut exits = BTreeSet::new();
    if !body
        .insts
        .iter()
        .any(|inst| matches!(inst, Inst::LimitEnter { .. }))
    {
        return exits;
    }

    let mut incoming = vec![0; body.blocks.len()];
    incoming[0] = 1; // Function entry is an edge too.
    for block in 0..body.blocks.len() {
        for_each_successor(body, block, |next| incoming[next.index()] += 1);
    }

    for (block, term) in body.terminators.iter().enumerate() {
        let Terminator::Branch { condition, yes, no } = *term else {
            continue;
        };
        let success = body.edges[yes.index()].target;
        if success == body.edges[no.index()].target {
            continue;
        }
        let rows = body.blocks[block].insts.get(&body.insts).unwrap();
        for inst in rows.iter().rev() {
            if let Inst::LimitEnter { admitted, .. } = *inst {
                if admitted == condition
                    && let Some(matched) = region(body, &permits, &incoming, success)
                {
                    exits.extend(matched);
                }
                break;
            }
            if matches!(inst, Inst::LimitExit)
                || !permits(inst)
                || inst.can_fail(body)
                || inst.fail(body).is_some()
            {
                break;
            }
        }
    }
    exits
}

fn region(
    body: &Body,
    permits: &impl Fn(&Inst) -> bool,
    incoming: &[usize],
    success: BlockId,
) -> Option<Vec<usize>> {
    let mut inside = BTreeMap::from([(success, 1)]);
    let mut pending = vec![success];
    let mut exits = Vec::new();
    'blocks: while let Some(block) = pending.pop() {
        let mut follow = |next: BlockId| match inside.entry(next) {
            Entry::Occupied(mut count) => *count.get_mut() += 1,
            Entry::Vacant(slot) => {
                slot.insert(1);
                pending.push(next);
            }
        };
        let range = body.blocks[block.index()].insts;
        for (offset, inst) in range.get(&body.insts).unwrap().iter().enumerate() {
            if matches!(inst, Inst::LimitExit) {
                exits.push(range.start as usize + offset);
                continue 'blocks;
            }
            if matches!(inst, Inst::LimitEnter { .. }) || !permits(inst) {
                return None;
            }
            if let Some(cleanup) = inst.fail(body) {
                follow(cleanup);
            } else if inst.can_fail(body) {
                return None;
            }
        }
        match body.terminators[block.index()] {
            Terminator::Jump(_)
            | Terminator::Branch { .. }
            | Terminator::Switch { .. }
            | Terminator::Raise {
                cleanup: Some(_), ..
            } => {
                terminator_successors(body, block.index(), follow);
            }
            Terminator::Return(_)
            | Terminator::Propagate
            | Terminator::Unreachable
            | Terminator::Raise { cleanup: None, .. } => return None,
        }
    }
    // Count only edges reached before an exit. A branch or failure after an
    // exit in a visited block can still be a side entrance.
    if exits.is_empty()
        || inside
            .iter()
            .any(|(block, &seen)| seen != incoming[block.index()])
    {
        return None;
    }
    Some(exits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOP_AND_CLEANUP: &str = "
core v1
sig g0 = (bool) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
b0(v0: bool):
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b6
b1:
  step fail b5
  branch v0, b2, b3
b2:
  branch v0, b1, b4
b3:
  raise bounds cleanup b5
b4:
  limit_exit
  return
b5:
  limit_exit
  propagate
b6:
  return
}
";

    #[test]
    fn pairs_loop_and_exceptional_exits() {
        let module = crate::text::parse(LOOP_AND_CLEANUP).unwrap();
        let body = module.functions[0].body.as_ref().unwrap();
        assert_eq!(
            matched_exits(body, |_| true),
            BTreeSet::from([
                body.blocks[4].insts.start as usize,
                body.blocks[5].insts.start as usize,
            ])
        );
    }

    #[test]
    fn refuses_edges_without_a_unique_open_scope() {
        for malformed in [
            LOOP_AND_CLEANUP.replace("b6:\n  return", "b6:\n  jump b5"),
            LOOP_AND_CLEANUP.replace("limit_exit\n  return", "limit_exit\n  jump b1"),
            LOOP_AND_CLEANUP.replace("step fail b5", "step"),
            LOOP_AND_CLEANUP.replace("raise bounds cleanup b5", "raise bounds"),
            LOOP_AND_CLEANUP.replace("b4:\n  limit_exit\n", "b4:\n"),
            LOOP_AND_CLEANUP.replace(
                "v2: bool, v3: u64 = limit_enter v1\n  branch v2, b1, b6",
                "v2: bool, v3: u64 = limit_enter v1\n  step fail b5\n  branch v2, b1, b6",
            ),
        ] {
            let module = crate::text::parse(&malformed).unwrap();
            let body = module.functions[0].body.as_ref().unwrap();
            assert!(matched_exits(body, |_| true).is_empty(), "{malformed}");
        }
    }

    #[test]
    fn nested_scope_certifies_only_inner_exit() {
        const NESTED: &str = "
core v1
sig g0 = (u64) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b6
b1:
  v4: bool, v5: u64 = limit_enter v1
  branch v4, b2, b5
b2:
  switch v0 [0 -> b3, 1 -> b4] else b3
b3:
  limit_exit
  limit_exit
  return
b4:
  limit_exit
  jump b5
b5:
  limit_exit
  return
b6:
  return
}
";
        let module = crate::text::parse(NESTED).unwrap();
        let body = module.functions[0].body.as_ref().unwrap();
        assert_eq!(
            matched_exits(body, |_| true),
            BTreeSet::from([
                body.blocks[3].insts.start as usize,
                body.blocks[4].insts.start as usize,
            ])
        );
    }
}
