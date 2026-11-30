//! Tests of the kernel module of the same name that run against the whole runtime.

use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use hirsel_rt_kernel::units::memory::stacks::UnitStack;

#[cfg(test)]
#[path = "unit_memory_tests.rs"]
mod tests;
