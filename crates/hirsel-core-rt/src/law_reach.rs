//! Tripwire reach counters of an observed run (`docs/laws.md`, "Tripwire reach").
//!
//! The entry unit of an observed build names its sites once, at process
//! entry. Each evaluation of a tripwire then updates two counters by the
//! site's dense index: no lock, no allocation and no lookup by text.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

struct Table {
    keys: &'static str,
    sites: Box<[Site]>,
}

#[derive(Default)]
struct Site {
    hits: AtomicU64,
    /// An `assert` site's failures; a `loop` site's high-water entry count.
    fails: AtomicU64,
}

static TABLE: OnceLock<Table> = OnceLock::new();

/// Size the reach table of a run that `HIRSEL_LAWS` observes. `keys` holds
/// `count` site keys in dense index order, each ended by a newline.
///
/// # Safety
/// Call at process entry, before the launcher takes `HIRSEL_LAWS` and before
/// threads start. `keys` names `len` bytes of UTF-8 that live for the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_law_reach_sites(keys: *const u8, len: usize, count: usize) {
    if std::env::var_os("HIRSEL_LAWS").is_none() {
        return;
    }
    // SAFETY: the entry unit pins these bytes in its data for the process.
    #[expect(
        clippy::disallowed_methods,
        reason = "the keys are the compiler-emitted site table, UTF-8 by construction"
    )]
    let keys = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(keys, len)) };
    let sites = std::iter::repeat_with(Site::default).take(count).collect();
    let _ = TABLE.set(Table { keys, sites });
}

/// Count one evaluation of tripwire `site`, and a failure when `cond` is 0.
/// A run that is not observed, and an index past the table, count nothing.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_law_reach(site: u64, cond: u8) {
    let Some(site) = TABLE.get().and_then(|table| table.sites.get(site as usize)) else {
        return;
    };
    bump(&site.hits);
    if cond == 0 {
        bump(&site.fails);
    }
}

/// Count one body entry of limited loop `site`, which `entered` entries of
/// the same run of the loop came before. The first entry is a hit; the
/// high-water count is the most entries one run made, the one the limit
/// refuses included. A run that is not observed, and an index past the
/// table, count nothing.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_law_reach_loop(site: u64, entered: u64) {
    let Some(site) = TABLE.get().and_then(|table| table.sites.get(site as usize)) else {
        return;
    };
    if entered == 0 {
        bump(&site.hits);
    }
    site.fails
        .fetch_max(entered.saturating_add(1), Ordering::Relaxed);
}

fn bump(counter: &AtomicU64) {
    let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1));
}

/// Each site's key with its hits and its fails (`assert`) or high-water
/// entry count (`loop`), in dense index order. Empty when
/// the run is not observed or its entry named no sites.
pub fn rows() -> impl Iterator<Item = (&'static str, u64, u64)> {
    TABLE.get().into_iter().flat_map(|table| {
        table.keys.lines().zip(&table.sites).map(|(key, site)| {
            (
                key,
                site.hits.load(Ordering::Relaxed),
                site.fails.load(Ordering::Relaxed),
            )
        })
    })
}
