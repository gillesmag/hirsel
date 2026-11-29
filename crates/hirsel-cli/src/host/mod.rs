//! OS-specific process launch and test fixtures.
#[cfg(target_os = "linux")]
#[path = "linux/spawn.rs"]
pub(crate) mod spawn;
#[cfg(target_os = "macos")]
#[path = "darwin/spawn.rs"]
pub(crate) mod spawn;

#[cfg(all(test, target_os = "linux"))]
#[path = "linux/mod.rs"]
pub(crate) mod fixtures;
#[cfg(all(test, target_os = "macos"))]
#[path = "darwin/mod.rs"]
pub(crate) mod fixtures;
