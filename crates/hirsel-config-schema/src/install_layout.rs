//! Relative directory names shared by an installed toolchain's producers and consumers.

pub const PACKAGES: &str = "core-packages";
pub const COMPUTE: &str = "compute";
pub const LINK_KIT: &str = "link/kit";
pub const LIBEXEC: &str = "libexec/hirsel";

/// Whether a canonical slash-delimited manifest path names a leaf under `directory`.
pub fn under(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|suffix| suffix.starts_with('/'))
}
