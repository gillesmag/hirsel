#[cfg(target_os = "linux")]
#[path = "linux/offline_editor.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "darwin/offline_editor.rs"]
mod imp;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use imp::offline_editor;
