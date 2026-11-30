//! Plan, execute and record checked Hirsel tests.

pub mod coverage;
pub mod property_corpus;
mod source_hash;
pub mod test_run;

#[cfg(test)]
hirsel_guard::install!();
