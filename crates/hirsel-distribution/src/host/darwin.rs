/// The release host this worker was built for. Only arm64 macOS is released.
pub(crate) const HOST: &str = if cfg!(target_arch = "aarch64") {
    "aarch64-apple-darwin"
} else {
    "unsupported"
};
/// Terminal.app starts login shells, so bash on macOS reads `.bash_profile`.
pub(crate) const BASH_STARTUP: &str = ".bash_profile";
pub(crate) const LINUX_LOADER: Option<&str> = None;

pub(crate) fn tagged_provenance(_tag: &crate::Tag) -> Option<&'static str> {
    Some("release-macos.yml")
}
