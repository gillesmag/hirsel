//! Plan, execute and record checked Hirsel tests.

pub mod coverage;
pub mod law_lock;
pub mod property_corpus;
pub mod test_run;

#[cfg(test)]
hirsel_guard::install!();
