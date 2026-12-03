//! Source and settings shipped with the toolchain.
/// A bundled library file's physical path, module path and source.
pub type LibrarySource = (&'static str, &'static str, &'static str);

include!(concat!(env!("OUT_DIR"), "/core_sources.rs"));

pub mod vendor;

/// Hash of the bundle every compiler host shares: everything the checker
/// reads. A host's bundle adds its code generator library to it.
pub const CHECKER_DIGEST: [u8; 32] = COMMON_DIGEST;

/// Hash of the normalized bundle for the compiler's target. A build script
/// can ask for a cross target even when it links the build host's library.
pub fn digest(target: &str, target_os: &str) -> [u8; 32] {
    if target_os != "macos" {
        return COMMON_DIGEST;
    }
    DARWIN_DIGESTS
        .iter()
        .find(|(triple, _)| *triple == target)
        .expect("registered macOS compiler host")
        .1
}
