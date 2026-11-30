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
    groups: &[ObjectRef],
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
            if let Some(closure) = prepared.and_then(|inputs| inputs.projected(groups[group].hash))
            {
                for hash in closure {
                    budget.check()?;
                    let idx = groups
                        .binary_search_by_key(&hash, |g| g.hash)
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
