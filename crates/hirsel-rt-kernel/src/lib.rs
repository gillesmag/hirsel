//! Native runtime data types shared by providers, tasks and launchers.
#![deny(clippy::disallowed_methods)]

#[cfg(test)]
hirsel_guard::install!();

pub mod abi;
pub mod abi_sites;
pub mod abi_tasks;
#[cfg(feature = "charge-observation")]
pub mod admission_sweep;
#[cfg(feature = "memcheck")]
pub mod allocation_check;
#[cfg(feature = "allocation-count")]
pub mod allocation_count;
pub mod allocator;
pub mod backing_observation;
pub mod block;
pub mod cause;
pub mod cause_data;
pub mod causes;
pub mod cell;
pub mod channel;
#[cfg(any(feature = "unit-check", feature = "memcheck"))]
pub mod checked_heap;
pub mod code;
pub mod context;
pub mod counted;
pub mod custody;
pub mod data_decode;
pub mod entry;
pub mod execution;
pub mod extent;
pub mod fiber;
pub mod foreign;
pub mod frame_list;
pub mod funding;
pub mod glue;
pub mod growth;
pub mod heap;
pub mod host;
pub mod installed;
#[cfg(any(feature = "charge-observation", feature = "unit-check"))]
pub mod io_sweep;
pub mod isolate;
pub mod latest;
mod law_timing;
pub mod limit;
mod mailbox;
#[cfg(feature = "prof")]
pub mod mem_prof;
#[cfg(any(test, feature = "prof"))]
pub mod mem_sampler;
pub mod object_abi;
#[cfg(any(feature = "unit-check", feature = "charge-observation"))]
pub mod peak;
pub mod process;
#[cfg(feature = "prof")]
pub mod prof;
#[cfg(feature = "prof")]
pub mod prof_sampler;
#[cfg(feature = "prof")]
mod prof_stack;
pub mod provider;
pub mod readiness;
#[cfg(feature = "record")]
pub mod recording;
pub mod region;
pub mod retention;
mod returns;
pub mod run_stop;
#[cfg(any(test, feature = "testing", feature = "unit-check"))]
pub mod schedule_script;
pub mod shards;
pub mod shared;
mod size_class;
pub mod slot_pool;
pub mod split_bytes;
pub mod stack;
pub mod stack_guard;
pub mod steps;
pub mod task_heap;
pub mod tasks;
pub mod telemetry;
pub mod unit;
pub mod units;
pub mod units_lang;
pub mod wake_phases;
pub mod worker_fault;
pub mod worker_tls;

pub use context::{Context, HelperAbi, HelperBindings, MapKeys, map_keys};
