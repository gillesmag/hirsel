//! The handles of a `SimDir` root (CA-verification V4 Tier 2): every directory and file
//! opened at or below it. Their listings come in name order, their metadata carries
//! the epoch mtime, a zero directory size and inodes numbered in first-seen order,
//! and their temporary names count, so nothing a test reads depends on the host.
use super::OsProvider;
use hirsel_rt_kernel::provider::Outcome;

impl OsProvider {
    /// Mark `handle`, a directory the run made empty for a `SimDir` slot, as its root.
    pub(crate) fn mark_sim(&self, handle: u64) {
        self.tables().sim.insert(handle);
    }

    pub(super) fn is_sim(&self, handle: u64) -> bool {
        self.tables().sim.contains(&handle)
    }

    /// `id`, opened below `from`, is a `SimDir` handle when `from` is one.
    pub(super) fn derived(&self, from: u64, id: u64) -> u64 {
        let mut tables = self.tables();
        if tables.sim.contains(&from) {
            tables.sim.insert(id);
        }
        id
    }

    /// STAT's Outcome and inode for an entry reached through `handle`.
    pub(super) fn sim_stat(&self, handle: u64, mut outcome: Outcome, inode: u64) -> (Outcome, u64) {
        let mut tables = self.tables();
        if !tables.sim.contains(&handle) {
            return (outcome, inode);
        }
        outcome.written = 0;
        if outcome.kind == super::metadata::file_kind(libc::S_IFDIR) {
            outcome.value = 0;
        }
        let next = tables.sim_inodes.len() as u64 + 1;
        (outcome, *tables.sim_inodes.entry(inode).or_insert(next))
    }
}
