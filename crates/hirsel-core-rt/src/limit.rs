//! Tests of the kernel module of the same name that run against the whole runtime.

#[cfg(test)]
#[path = "pooled_funding_tests.rs"]
mod pooled_funding_tests;

#[cfg(test)]
#[path = "limit_refund_tests.rs"]
mod refund_tests;

#[cfg(test)]
#[path = "limit_bound_tests.rs"]
mod bound_tests;
