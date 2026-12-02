/// The release host this worker was built for.
pub(crate) const HOST: &str = if !cfg!(target_env = "gnu") {
    "unsupported"
} else if cfg!(target_arch = "x86_64") {
    "x86_64-unknown-linux-gnu"
} else if cfg!(target_arch = "aarch64") {
    "aarch64-unknown-linux-gnu"
} else {
    "unsupported"
};
pub(crate) const LINUX_LOADER: Option<&str> = if cfg!(target_arch = "aarch64") {
    Some("/lib/ld-linux-aarch64.so.1")
} else {
    Some("/lib64/ld-linux-x86-64.so.2")
};
/// Interactive bash on Linux reads `.bashrc`.
pub(crate) const BASH_STARTUP: &str = ".bashrc";

pub(crate) fn tagged_provenance(tag: &crate::Tag) -> Option<&'static str> {
    tag.version().pre.is_empty().then_some("release.yml")
}
