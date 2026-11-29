//! Source and settings shipped with the toolchain.
include!(concat!(env!("OUT_DIR"), "/core_sources.rs"));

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
