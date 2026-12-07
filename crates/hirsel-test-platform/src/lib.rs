//! Host checks and loopback peers used by the native fixture tests.

pub mod imds;
#[path = "host/loopback.rs"]
pub mod loopback;
#[path = "host/openat2_required.rs"]
pub mod openat2_required;

#[path = "host/process.rs"]
pub mod process;

#[path = "host/resolver.rs"]
pub mod resolver;

#[path = "host/offline.rs"]
pub mod offline;
