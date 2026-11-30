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
    retained: &Debit<'_>,
) -> Result<Vec<Vec<usize>>, AdmissionError> {
    let budget = retained.scratch();
    charge_rows::<usize>(&budget, out.len())?;
    let mut marked = vec![usize::MAX; out.len()];
    charge_rows::<Vec<usize>>(retained, roots.len())?;
    let mut exports = Vec::with_capacity(roots.len());
    for (row, root) in roots.into_iter().enumerate() {
        let mut reached = Vec::new();
        marked[root.group] = row;
        retained.reserve(&mut reached, 1)?;
        reached.push(root.group);
        for &(_, group) in secondary
            .iter()
            .filter(|&&(export, group)| export == row && group != root.group)
        {
            marked[group] = row;
            retained.reserve(&mut reached, 1)?;
            reached.push(group);
        }
        let mut cursor = 0;
        while let Some(&group) = reached.get(cursor) {
            budget.check()?;
            for &child in &out[group] {
                budget.check()?;
                if marked[child] != row {
                    marked[child] = row;
                    retained.reserve(&mut reached, 1)?;
                    reached.push(child);
                }
            }
            cursor += 1;
        }
        reached.sort_unstable();
        exports.push(reached);
    }
    Ok(exports)
}
