//! FORM v1 memory operations. Emitters own layout, moves and drop recipes.
//! Logical capacity refusal is recoverable; host exhaustion is a run stop.

#[cfg(test)]
mod embed_stop_tests;
#[cfg(test)]
#[path = "../../../tools/test_support/loopback.rs"]
#[allow(dead_code)]
mod loopback;
#[cfg(test)]
hirsel_guard::install!();

pub mod abi;
pub mod abi_host;
pub mod abi_tasks;
#[cfg(test)]
mod allocator;
mod argon2id;
mod backing_observation;
pub mod channel;
pub mod code;
pub mod contain;
pub mod counted;
mod coverage;
mod crc;
mod crc32c;
pub mod cred;
mod data_decode;
mod destination;
#[cfg(not(feature = "standalone"))]
pub mod embed;
pub mod entry;
mod env;
#[path = "host/exec_grant.rs"]
mod exec;
#[path = "host/exec_runtime.rs"]
mod exec_runtime;
#[cfg(test)]
mod fiber {
    mod stop_tests {
        include!("fiber_stop_tests.rs");
    }
}
pub mod flow;
pub mod foreign;

pub mod host;
pub mod host_file;
pub(crate) use tasks::host_input;
pub mod host_ops;
pub mod isa;
pub mod latest;
#[cfg(feature = "record")]
mod law;
pub mod limit;
mod media;
#[cfg(feature = "prof")]
mod mem_prof;
#[cfg(any(test, feature = "prof"))]
mod mem_sampler;
pub mod net;
pub mod os;
mod os_net;
mod os_resolve;
mod os_tls;
use host::unix_api as os_unix;
pub use os_tls::packet_cipher::PacketCipher;
#[cfg(any(test, feature = "charge-observation"))]
pub mod peak;
pub mod process;
#[cfg(feature = "prof")]
mod prof_stack;
mod provide;
pub mod provider;
mod resolve;
pub mod run_stop;
#[cfg(any(test, feature = "testing"))]
pub mod schedule_script;
mod scram;
pub mod secret;
mod sha1;
mod sha256;
mod sha512;
pub mod shared;
mod signature;
#[cfg(all(feature = "standalone", not(test)))]
mod standalone_allocator;
mod stdin;
mod stdin_secret;
pub mod steps;
mod stop_signals;
#[cfg(feature = "record")]
pub mod tape;
mod task_heap;
pub mod tasks;
mod term_restore;
#[cfg(feature = "testing")]
extern crate hirsel_rt_crash_model as _;
pub mod test_teardown;
pub mod tls;
pub mod tls_server;
mod udp_net;
mod units;
pub mod units_lang;
mod unix_net;
mod zero;
/// The unit connection path's round-trip measurement (`examples/units_conn.rs`).
#[cfg(not(test))]
#[doc(hidden)]
pub use units::ledger::bench::conn_pingpong as units_conn_pingpong;
pub use units_lang::bench::pingpong as units_lang_pingpong;
mod xxh3;

mod frame_list;

pub mod context;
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
mod provider_s0_tests;
#[cfg(test)]
mod provider_tests;
#[cfg(test)]
mod unix_join_tests;
#[cfg(test)]
mod unix_race_tests;

#[cfg(test)]
mod tasks_tests;

#[cfg(test)]
mod schedule_tests;

#[cfg(test)]
mod entry_tests;
#[cfg(test)]
mod host_file_tests;
#[cfg(test)]
mod host_ops_tests;
#[cfg(test)]
mod net_idle_tests;
#[cfg(test)]
mod net_tests;

#[cfg(test)]
mod retry_tests;

#[cfg(test)]
mod openat2_required;

#[cfg(test)]
mod test_process;

#[cfg(test)]
mod isolate_tests;

pub mod abi_sites;

#[cfg(test)]
mod sites_tests;

#[cfg(feature = "prof")]
pub(crate) mod prof;

#[cfg(all(feature = "prof", feature = "testing"))]
pub use prof::testing as prof_testing;

#[cfg(feature = "prof")]
#[unsafe(no_mangle)]
pub static hirsel_core_prof_runtime: u8 = 1;
