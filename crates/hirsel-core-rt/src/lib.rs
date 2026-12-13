//! FORM v1 memory operations. Emitters own layout, moves and drop recipes.
//! Logical capacity refusal is recoverable; host exhaustion is a run stop.
#![deny(clippy::disallowed_methods)]

#[cfg(test)]
mod embed_stop_tests;
/// A fixed tool (the system C compiler, a shell) or a program a test built, with this
/// process's environment. A test re-runs itself through `hirsel_test_platform::process`.
#[cfg(test)]
mod test_command {
    #[expect(
        clippy::disallowed_methods,
        reason = "a test runs a fixed tool or its build"
    )]
    pub(crate) fn tool(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
        std::process::Command::new(program)
    }
}
#[cfg(test)]
use hirsel_test_platform::loopback;
#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod allocator;
#[cfg(test)]
mod channel;
pub mod contain;
mod coverage;
pub mod data_decode;
mod destination;
#[cfg(not(feature = "standalone"))]
pub mod embed;
#[cfg(test)]
mod fiber {
    mod stop_tests {
        include!("fiber_stop_tests.rs");
    }
}
pub mod flow;
mod host;
pub mod isa;
#[cfg(feature = "record")]
mod law;
#[cfg(feature = "record")]
pub mod law_reach;
#[cfg(test)]
mod limit;
pub mod pack_rows;
#[cfg(test)]
mod peak;
pub mod process;
mod provide;
#[cfg(all(feature = "standalone", not(test)))]
mod standalone_allocator;
#[cfg(test)]
mod steps;
#[cfg(feature = "record")]
pub mod tape;
#[cfg(test)]
mod task_heap;
#[cfg(test)]
mod tasks;
#[cfg(feature = "testing")]
extern crate hirsel_rt_crash_model as _;
pub mod test_teardown;
#[cfg(test)]
mod units;
#[cfg(test)]
mod units_lang;

#[cfg(test)]
mod frame_list;

use hirsel_rt_kernel::Context;
#[cfg(test)]
mod causes_tests;
#[cfg(test)]
mod compact_tests;
#[cfg(test)]
mod counted_tests;
#[cfg(test)]
mod region_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod exec_slots_tests;
#[cfg(test)]
mod listing_provider_tests;
#[cfg(test)]
mod provider_s0_tests;
#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "test rig: the host-file cases make a second name of one file; nothing here publishes"
)]
mod provider_tests;
#[cfg(test)]
mod remove_tree_tests;
#[cfg(test)]
mod unix_join_tests;
#[cfg(test)]
mod unix_race_tests;

#[cfg(test)]
mod tasks_drop_tests;
#[cfg(test)]
mod tasks_tests;
#[cfg(test)]
mod timed_park_tests;

#[cfg(test)]
mod pq_exchange_tests;
#[cfg(test)]
mod schedule_tests;
#[cfg(test)]
mod sim_world_host_tests;

#[cfg(test)]
mod entry_cores_tests;
#[cfg(test)]
mod entry_tests;
#[cfg(test)]
mod host_file_tests;
#[cfg(test)]
mod host_ops_tests;
#[cfg(test)]
mod net_accept_tests;
#[cfg(test)]
mod net_idle_tests;
#[cfg(test)]
mod net_permits_connect_tests;
#[cfg(test)]
mod net_tests;
#[cfg(test)]
mod shared_detach_tests;
#[cfg(test)]
mod sleep_subms_tests;
#[cfg(test)]
mod tcp_info_tests;

#[cfg(test)]
mod retry_tests;

#[cfg(test)]
use hirsel_test_platform::openat2_required;

#[cfg(test)]
mod isolate_tests;

#[cfg(test)]
mod sites_tests;

#[cfg(all(test, feature = "prof"))]
mod prof;

#[cfg(feature = "prof")]
#[unsafe(no_mangle)]
pub static hirsel_core_prof_runtime: u8 = 1;

#[cfg(feature = "sim-world")]
mod sim_world_entry;
