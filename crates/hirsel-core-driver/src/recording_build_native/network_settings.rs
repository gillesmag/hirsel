use std::path::{Path, PathBuf};

pub(super) const READINESS: &str = match crate::host::HOST_TARGET.os() {
    hirsel_core_layout::Os::Linux => "Epoll",
    hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => "Kqueue",
};

pub(super) fn write(directory: &Path, backend: &str) -> PathBuf {
    let path = directory.join(format!("network-{backend}.hcfg"));
    std::fs::write(
        &path,
        format!("host_v1.Network(udp: Some(UdpSettings(backend: Some({backend}))))"),
    )
    .unwrap();
    path
}
