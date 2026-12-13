// Link the mimalloc native library in the driver and its test harnesses when enabled.
#[cfg(feature = "mimalloc")]
use mimalloc as _;
#[cfg(feature = "mimalloc")]
unsafe extern "C" {
    fn mi_collect(force: bool);
    fn mi_option_set(option: libc::c_int, value: libc::c_long);
}

/// `mi_option_page_commit_on_demand` (mimalloc v3 `mimalloc.h`).
#[cfg(feature = "mimalloc")]
const PAGE_COMMIT_ON_DEMAND: libc::c_int = 40;

/// Make the memory limit count what the process holds. Call it first in
/// `main`, before any other thread starts.
///
/// Linux `RLIMIT_DATA` counts every writable page, touched or not, and
/// mimalloc commits a whole page (up to 4 MiB) when opening one. Enabling
/// on-demand commit keeps the count near resident memory. mimalloc reads its
/// options before `main`, so this sets the option rather than its default. On
/// Linux, freed memory also stops counting (`host::limit_region`).
pub fn configure_allocator() {
    #[cfg(feature = "mimalloc")]
    // SAFETY: no other thread exists yet; setting an option does not allocate.
    unsafe {
        mi_option_set(PAGE_COMMIT_ON_DEMAND, 1)
    };
    #[cfg(feature = "mimalloc")]
    crate::host::limit_region();
    #[cfg(feature = "mimalloc")]
    hirsel_rt_kernel::units::set_allocator_collect_hook(collect_allocator);
}

#[cfg(feature = "mimalloc")]
fn collect_allocator(force: bool) {
    // SAFETY: mimalloc can collect the calling thread's heap at any time.
    unsafe {
        mi_collect(force);
    }
}

/// Return the allocator's free pages to the system, as an idle server does.
pub fn release_unused_pages() {
    #[cfg(feature = "mimalloc")]
    collect_allocator(true);
}
