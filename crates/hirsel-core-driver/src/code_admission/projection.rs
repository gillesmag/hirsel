//! Project each verified export onto the groups retained by its executable image.
use super::*;

pub(in crate::code_admission) struct CheckedGroups {
    pub(in crate::code_admission) exports: Vec<Vec<usize>>,
    pub(in crate::code_admission) place: Option<Vec<usize>>,
}

pub(super) fn export_groups(
    roots: Vec<MemberIndex>,
    secondary: &[(usize, usize)],
    out: &[Vec<usize>],
    group_hashes: &[ContentHash],
    prepared: Option<&super::super::PreparedObjects>,
    retained: &Debit<'_>,
) -> Result<Vec<Vec<usize>>, AdmissionError> {
    let budget = retained.scratch();
    charge_rows::<usize>(&budget, out.len())?;
    let mut marked = vec![usize::MAX; out.len()];
    charge_rows::<Vec<usize>>(retained, roots.len())?;
    let mut exports = Vec::with_capacity(roots.len());
    let mut pending = Vec::new();
    budget.reserve(&mut pending, out.len())?;
    for (row, root) in roots.into_iter().enumerate() {
        let mut reached = Vec::new();
        let mut add = |group: usize| -> Result<bool, AdmissionError> {
            if marked[group] == row {
                return Ok(false);
            }
            marked[group] = row;
            retained.reserve(&mut reached, 1)?;
            reached.push(group);
            Ok(true)
        };
        for group in std::iter::once(root.group).chain(
            secondary
                .iter()
                .filter_map(|&(export, group)| (export == row).then_some(group)),
        ) {
            if add(group)? {
                pending.push(group);
            }
        }
        while let Some(group) = pending.pop() {
            budget.check()?;
            if let Some(closure) = prepared.and_then(|inputs| inputs.projected(group_hashes[group]))
            {
                for hash in closure {
                    budget.check()?;
                    let idx = group_hashes
                        .binary_search(&hash)
                        .map_err(|_| AdmissionError::Missing(hash))?;
                    add(idx)?;
                }
            } else {
                for &child in &out[group] {
                    budget.check()?;
                    if add(child)? {
                        pending.push(child);
                    }
                }
            }
        }
        reached.sort_unstable();
        exports.push(reached);
    }
    Ok(exports)
}

// Record each internal edge when resolving the member's slots. The forward and
// reverse searches then prove strong connectivity without decoding an edge again.
// The edges of one group are given back when the next group is walked.
pub(super) struct InternalEdges<'b> {
    forward: Vec<Vec<usize>>,
    reverse: Vec<Vec<usize>>,
    debit: Debit<'b>,
}

impl<'b> InternalEdges<'b> {
    pub(super) fn new(members: usize, budget: &Debit<'b>) -> Result<Self, AdmissionError> {
        let debit = budget.scratch();
        charge_rows::<Vec<usize>>(&debit, members.saturating_mul(2))?;
        Ok(Self {
            forward: vec![Vec::new(); members],
            reverse: vec![Vec::new(); members],
            debit,
        })
    }

    pub(super) fn push(&mut self, source: usize, target: usize) -> Result<(), AdmissionError> {
        self.debit.reserve(&mut self.forward[source], 1)?;
        self.forward[source].push(target);
        self.debit.reserve(&mut self.reverse[target], 1)?;
        self.reverse[target].push(source);
        Ok(())
    }

    pub(super) fn strongly_connected(&self) -> Result<bool, AdmissionError> {
        let n = self.forward.len();
        if n <= 1 {
            return Ok(n == 1);
        }
        let budget = self.debit.scratch();
        charge_rows::<bool>(&budget, n)?;
        charge_rows::<usize>(&budget, n)?;
        let mut seen = vec![false; n];
        let mut pending = Vec::with_capacity(n);
        for graph in [&self.forward, &self.reverse] {
            seen.fill(false);
            seen[0] = true;
            pending.push(0);
            let mut reached = 0;
            while let Some(node) = pending.pop() {
                reached += 1;
                for &target in &graph[node] {
                    budget.check()?;
                    if !std::mem::replace(&mut seen[target], true) {
                        pending.push(target);
                    }
                }
            }
            if reached != n {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub(super) fn acyclic(
    graph: &[Vec<usize>],
    mut indegree: Vec<usize>,
    mut pending: Vec<usize>,
    budget: &Debit<'_>,
    mut visit: impl FnMut(usize),
) -> Result<bool, AdmissionError> {
    pending.extend(
        indegree
            .iter()
            .enumerate()
            .filter_map(|(i, &n)| (n == 0).then_some(i)),
    );
    let mut removed = 0;
    while let Some(node) = pending.pop() {
        budget.check()?;
        removed += 1;
        visit(node);
        for &target in &graph[node] {
            budget.check()?;
            indegree[target] -= 1;
            if indegree[target] == 0 {
                pending.push(target);
            }
        }
    }
    Ok(removed == graph.len())
}
