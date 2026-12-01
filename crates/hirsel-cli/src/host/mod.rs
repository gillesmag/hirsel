//! OS-specific process launch, filesystem notifications and test fixtures.
#[cfg(target_os = "linux")]
#[path = "linux/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "macos")]
#[path = "darwin/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "linux")]
#[path = "linux/shm.rs"]
pub(crate) mod shm;
#[cfg(target_os = "macos")]
#[path = "darwin/shm.rs"]
pub(crate) mod shm;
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
