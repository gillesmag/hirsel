//! Tests of the kernel module of the same name that run against the whole runtime.

use hirsel_rt_kernel::units::*;

use hirsel_rt_reactor::ready::Ready;

use hirsel_rt_kernel::units::hooks::take_xready;

#[path = "unit_memory.rs"]
mod memory;

#[path = "units_directory.rs"]
mod directory;

#[path = "units_host.rs"]
mod host_calls;

#[path = "units_ledger.rs"]
mod ledger;

#[path = "units_plan.rs"]
mod plan;

#[path = "units_check_run.rs"]
mod check;

#[path = "units_cross_slot_tests.rs"]
mod cross_slot;
