//! Tests of the kernel module of the same name that run against the whole runtime.

use hirsel_rt_kernel::units::pool;

use std::sync::{Condvar, Mutex};

#[cfg(test)]
#[path = "units_host_tests.rs"]
mod tests;
