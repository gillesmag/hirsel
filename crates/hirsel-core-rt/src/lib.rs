//! FORM v1 memory operations. Emitters own layout, moves and drop recipes.
//! Logical capacity refusal is recoverable; host exhaustion is a run stop.

#[cfg(test)]
mod embed_stop_tests;
#[cfg(test)]
use hirsel_test_platform::loopback;
#[cfg(test)]
hirsel_guard::install!();

pub mod abi_host;
#[cfg(test)]
mod allocator;
mod argon2id;
#[cfg(test)]
mod channel;
pub mod contain;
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
pub mod runner_bindings;
#[cfg(test)]
mod fiber {
    mod stop_tests {
        include!("fiber_stop_tests.rs");
    }
}
pub mod flow;
pub mod host;
pub mod host_file;
pub mod host_ops;
pub mod isa;
#[cfg(feature = "record")]
mod law;
#[cfg(feature = "record")]
pub mod law_reach;
#[cfg(test)]
mod limit;
mod media;
pub mod net;
pub mod os;
mod os_net;
mod os_resolve;
mod os_tls;
pub mod pack_rows;
mod places;
use host::unix_api as os_unix;
pub use os_tls::packet_cipher::PacketCipher;
#[cfg(test)]
mod peak;
pub mod process;
mod provide;
pub mod provider;
mod resolve;
mod scram;
pub mod secret;
mod sha1;
mod sha256;
mod sha512;
mod signature;
#[cfg(all(feature = "standalone", not(test)))]
mod standalone_allocator;
mod stdin;
mod stdin_secret;
#[cfg(test)]
mod steps;
mod stop_signals;
#[cfg(feature = "record")]
pub mod tape;
#[cfg(test)]
mod task_heap;
#[cfg(test)]
mod tasks;
mod term_restore;
#[cfg(feature = "testing")]
extern crate hirsel_rt_crash_model as _;
pub mod test_teardown;
pub mod tls;
pub mod tls_server;
mod udp_net;
#[cfg(test)]
mod units;
#[cfg(test)]
mod units_lang;
mod unix_net;
mod xxh3;
mod zero;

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
mod provider_s0_tests;
#[cfg(test)]
mod provider_tests;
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
use hirsel_test_platform::openat2_required;

#[cfg(test)]
mod test_process;

#[cfg(test)]
mod isolate_tests;

pub mod abi_sites;

#[cfg(test)]
mod sites_tests;

#[cfg(all(test, feature = "prof"))]
mod prof;

#[cfg(feature = "prof")]
#[unsafe(no_mangle)]
pub static hirsel_core_prof_runtime: u8 = 1;
