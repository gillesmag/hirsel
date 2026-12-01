use hirsel_core_ids::{CompilerIdentity, ContentHash};

include!(concat!(env!("OUT_DIR"), "/compiler.rs"));

pub const IDENTITY: CompilerIdentity = CompilerIdentity(ContentHash(COMPILER));

/// The checker's identity: [`IDENTITY`] over the bundle every host shares,
/// without a host's code generator library. Checked images record it, so one
/// image key names the same bytes on every host (PKG §10). It equals
/// [`IDENTITY`] on a host whose bundle adds nothing to the shared one.
pub const CHECKER: CompilerIdentity = CompilerIdentity(ContentHash(CHECKER_BYTES));

/// The identity the images of a driver for `compiler` record: [`CHECKER`]
/// for this compiler, and any other identity as it is.
pub fn checker(compiler: CompilerIdentity) -> CompilerIdentity {
    if compiler == IDENTITY {
        CHECKER
    } else {
        compiler
    }
}

#[cfg(test)]
hirsel_guard::install!();
