#[cfg(target_os = "linux")]
mod repair;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
pub use service::run;
#[cfg(not(target_os = "linux"))]
pub fn run() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}
