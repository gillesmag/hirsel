pub const PACKAGES: &str = "core-packages";
pub const COMPUTE: &str = "compute";
pub const LINK_KIT: &str = "link/kit";
pub const LIBEXEC: &str = "libexec/hirsel";

pub fn under(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|suffix| suffix.starts_with('/'))
}
