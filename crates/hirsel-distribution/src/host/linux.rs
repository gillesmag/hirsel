/// The release host this worker was built for. Only x86_64 Linux is released.
pub(crate) const HOST: &str = if cfg!(target_arch = "x86_64") {
    "x86_64-unknown-linux-gnu"
} else {
    "unsupported"
};
/// Interactive bash on Linux reads `.bashrc`.
pub(crate) const BASH_STARTUP: &str = ".bashrc";
