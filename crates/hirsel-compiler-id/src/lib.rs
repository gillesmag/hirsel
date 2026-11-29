use hirsel_core_ids::{CompilerIdentity, ContentHash};

include!(concat!(env!("OUT_DIR"), "/compiler.rs"));

pub const IDENTITY: CompilerIdentity = CompilerIdentity(ContentHash(COMPILER));

#[cfg(test)]
hirsel_guard::install!();
