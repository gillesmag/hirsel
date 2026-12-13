use super::*;

impl Stale {
    pub(in crate::wf) fn plain(&self) -> Vec<(usize, usize, Vec<usize>, Vec<usize>)> {
        let mut written = vec![false; self.width];
        let mut mark = |bits: &mut dyn Iterator<Item = u32>| {
            for b in bits {
                written[b as usize] = true;
            }
        };
        for x in self.addrs.values() {
            mark(&mut x.full.iter().chain(&x.clear).copied());
        }
        for x in &self.writes {
            mark(
                &mut x
                    .deep
                    .iter()
                    .copied()
                    .chain(x.cased.iter().map(|&(_, b)| b)),
            );
        }
        for x in self
            .begins
            .values()
            .chain(self.escapes.values())
            .chain(self.view_calls.values())
        {
            mark(&mut x.iter().copied());
        }
        for (clears, moves) in self.edges.values() {
            mark(
                &mut clears
                    .iter()
                    .copied()
                    .chain(moves.iter().map(|&(_, _, to, _)| to)),
            );
        }
        for x in self.defs.values() {
            mark(&mut x.iter().map(|&(to, _)| to));
        }
        let by = |of: &HashMap<usize, Vec<u32>>, b: u32| {
            let mut keys: Vec<usize> = of
                .iter()
                .filter(|(_, bits)| bits.contains(&b))
                .map(|(&k, _)| k)
                .collect();
            keys.sort_unstable();
            keys
        };
        (self.bit.iter().enumerate())
            .filter(|&(_, &b)| b != NONE && !written[b as usize])
            .map(|(v, &b)| {
                (
                    v,
                    self.at + b as usize,
                    by(&self.consumes, b),
                    by(&self.deads, b),
                )
            })
            .collect()
    }
}
