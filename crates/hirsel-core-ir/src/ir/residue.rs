//! Diagnostic facts over a linked, well-formed CoreIR closure, before native
//! specialization. The planner and the diagnostic report use the same site facts.
use crate::*;
use body::{Facts, State};
use std::collections::{BTreeMap, BTreeSet};
mod body;
mod checks;
mod domain;
pub(crate) mod loops;
mod planner;
pub mod reservation;
pub use domain::{Interval, unchecked};
pub use loops::{guarded_loops, version, version_unit};
pub use planner::{specialize, specialize_unit};

/// Facts just before the reported instruction or terminator. Operands are
/// relative to the reported function.
pub struct SiteFacts<'a> {
    body: &'a Facts<'a>,
    state: &'a State,
}
impl SiteFacts<'_> {
    pub fn interval(&self, value: ValueId) -> Option<Interval> {
        self.state.range(self.body, value)
    }
    pub fn implies(&self, left: ValueId, op: CompareOp, right: ValueId) -> bool {
        self.state.implies(self.body, left, op, right)
    }
    pub fn frozen(&self, address: AddressId) -> bool {
        self.body.frozen(address)
    }
}
pub struct Check<'a> {
    pub function: FuncId,
    pub headers: &'a [usize],
    pub block: usize,
    pub instruction: Option<usize>,
    pub facts: SiteFacts<'a>,
    pub anchor: Option<Anchor>,
    pub kind: &'static str,
    pub fact: String,
    pub proven: bool,
}

/// Natural loop membership by header. Multiple latches contribute to the same
/// loop. Recursion and straight-line checks have no intraprocedural header.
fn headers(b: &Body) -> Vec<Vec<usize>> {
    let dom = dominance::Flow::new(b);
    let mut parents = vec![vec![]; b.blocks.len()];
    let mut latches = BTreeMap::<usize, Vec<usize>>::new();
    for i in 0..b.blocks.len() {
        for_each_successor(b, i, |j| {
            parents[j.index()].push(i);
            if dom.block_dominates(j.index(), i) {
                latches.entry(j.index()).or_default().push(i);
            }
        });
    }
    let mut headers = vec![Vec::new(); b.blocks.len()];
    for (head, mut todo) in latches {
        let mut members = BTreeSet::from([head]);
        while let Some(i) = todo.pop() {
            if members.insert(i) {
                todo.extend(
                    parents[i]
                        .iter()
                        .copied()
                        .filter(|&p| dom.block_dominates(head, p)),
                );
            }
        }
        for i in members {
            headers[i].push(head);
        }
    }
    headers
}

/// Checked copies retain the original per-step window and failure sites.
pub fn checked_loop_blocks(b: &Body) -> BTreeSet<usize> {
    let checked: BTreeSet<_> = guarded_loops(b).map(|(h, _)| h).collect();
    if checked.is_empty() {
        return checked;
    }
    headers(b)
        .iter()
        .enumerate()
        .filter_map(|(i, enclosing)| enclosing.iter().any(|h| checked.contains(h)).then_some(i))
        .collect()
}

type Ranges = Vec<Option<Interval>>;

fn union(ranges: &mut Option<Ranges>, values: Ranges) {
    if let Some(old) = ranges {
        for (a, b) in old.iter_mut().zip(values) {
            *a = a.zip(b).map(|(x, y)| x.join(y));
        }
    } else {
        *ranges = Some(values);
    }
}

fn record_call(
    f: &Facts,
    s: &State,
    caller: usize,
    at: usize,
    call: CallId,
    calls: &mut [BTreeMap<(usize, usize), Ranges>],
) {
    let c = &f.b.calls[call.index()];
    if let Callee::Direct(g) = c.callee {
        let args = c
            .args
            .get(&f.b.pools.args)
            .unwrap()
            .iter()
            .map(|a| match a {
                Arg::Value(v) => s.range(f, *v),
                Arg::Address(_) => None,
            })
            .collect();
        calls[g.index()].insert((caller, at), args);
    }
}

fn postorder(m: &Module) -> Vec<usize> {
    let mut order = Vec::new();
    let mut seen = vec![false; m.functions.len()];
    for i in 0..m.functions.len() {
        let mut stack = vec![(i, false)];
        while let Some((i, exit)) = stack.pop() {
            if exit {
                order.push(i);
                continue;
            }
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            let Some(b) = &m.functions[i].body else {
                continue;
            };
            stack.push((i, true));
            stack.extend(b.calls.iter().filter_map(|c| {
                if let Callee::Direct(f) = c.callee {
                    Some((f.index(), false))
                } else {
                    None
                }
            }));
        }
    }
    order
}

fn observe<E>(
    f: &Facts,
    returns: &[Ranges],
    mut visit: impl FnMut(usize, Option<usize>, &State) -> Result<(), E>,
) -> Result<(), E> {
    for (i, block) in f.b.blocks.iter().enumerate() {
        let Some(mut state) = f.entry[i].clone() else {
            continue;
        };
        for at in block.insts.start..block.insts.start + block.insts.len {
            visit(i, Some(at as usize), &state)?;
            f.transfer(&mut state, &f.b.insts[at as usize], returns);
        }
        visit(i, None, &state)?;
    }
    Ok(())
}

/// `roots` are all external entries. Address-taken functions, exports, and
/// finalizers also admit their full parameter types. Return summaries use full
/// input types in callee-first order; a recursive back edge starts at full type.
/// Call inputs are joined over every site before refining private formals.
pub fn report<E>(
    m: &Module,
    roots: &[FuncId],
    mut emit: impl FnMut(Check<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let failures = failure::Failures::new(m);
    bodies(m, Some(roots), |id, f, returns| {
        let headers = headers(f.b);
        observe(f, returns, |block, at, s| {
            let anchor = at.map_or(f.b.blocks[block].anchor, |i| f.b.inst_anchors[i]);
            checks::at(f, s, block, at, &failures, |kind, proven, fact| {
                emit(Check {
                    function: id,
                    headers: &headers[block],
                    block,
                    anchor,
                    instruction: at,
                    facts: SiteFacts { body: f, state: s },
                    kind,
                    fact,
                    proven,
                })
            })
        })
    })
}

fn bodies<E>(
    m: &Module,
    roots: Option<&[FuncId]>,
    mut visit: impl FnMut(FuncId, &Facts<'_>, &[Ranges]) -> Result<(), E>,
) -> Result<(), E> {
    let order = postorder(m);
    let mut open: BTreeSet<_> = roots.unwrap_or_default().iter().copied().collect();
    open.extend(
        m.types
            .iter()
            .filter_map(|row| row.finalizer.map(|f| FuncId(f.0))),
    );
    let closed = roots.is_some() && step_contexts::self_contained(m);
    let mut returns = vec![vec![]; m.functions.len()];
    let mut calls = vec![BTreeMap::<(usize, usize), Ranges>::new(); m.functions.len()];
    for &i in &order {
        let function = &m.functions[i];
        let mut f = Facts::new(m, function);
        f.solve(&[], &returns);
        let mut result = None;
        observe(&f, &returns, |block, at, s| {
            if let Some(at) = at {
                match f.b.insts[at] {
                    Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                        open.insert(function);
                    }
                    Inst::Call { call } if closed => record_call(&f, s, i, at, call, &mut calls),
                    _ => {}
                }
            } else if let Terminator::Return(v) = f.b.terminators[block] {
                union(
                    &mut result,
                    v.get(&f.b.pools.values)
                        .unwrap()
                        .iter()
                        .map(|&v| s.range(&f, v))
                        .collect(),
                );
            }
            Ok(())
        })?;
        returns[i] = result.unwrap_or_default();
        if !closed {
            visit(FuncId(i as u32), &f, &returns)?;
        }
    }

    if !closed {
        return Ok(());
    }
    for &i in order.iter().rev() {
        let id = FuncId(i as u32);
        let function = &m.functions[i];
        let mut args = None;
        if !open.contains(&id) && !function.pack_export {
            for v in calls[i].values() {
                union(&mut args, v.clone());
            }
        }
        let mut f = Facts::new(m, function);
        f.solve(&args.unwrap_or_default(), &returns);
        visit(id, &f, &returns)?;
        observe(&f, &returns, |_, at, s| {
            if let Some(at) = at
                && let Inst::Call { call } = f.b.insts[at]
            {
                record_call(&f, s, i, at, call, &mut calls);
            }
            Ok(())
        })?;
    }
    Ok(())
}
