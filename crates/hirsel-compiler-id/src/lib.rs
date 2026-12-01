use hirsel_core_ids::{CompilerIdentity, ContentHash};

include!(concat!(env!("OUT_DIR"), "/compiler.rs"));

/// This compiler, whose checked images record the checker's identity: the
/// same closure over the bundle every host shares (PKG §10). The two are equal
/// on a host whose bundle adds nothing to the shared one. It carries the link
/// closure the launcher's FFI-3 reviews qualify.
pub const IDENTITY: CompilerIdentity =
    CompilerIdentity::checked_as(ContentHash(COMPILER), ContentHash(CHECKER_BYTES))
        .reviewing(X86_CLOSURE);

#[cfg(test)]
hirsel_guard::install!();
