#[cfg(test)]
hirsel_guard::install!();

#[cfg(hirsel_fault_laws)]
pub mod fault;

pub mod imds;
#[path = "host/loopback.rs"]
pub mod loopback;
#[path = "host/openat2_required.rs"]
pub mod openat2_required;

#[path = "host/process.rs"]
pub mod process;

#[path = "host/resolver.rs"]
pub mod resolver;

#[path = "host/offline.rs"]
pub mod offline;
