/// Candidates for one port-zero bind. Zero delegates selection to the provider.
pub enum BindPorts {
    Kernel,
    Granted(Vec<u16>),
}

impl BindPorts {
    pub(crate) fn from_ranges(ranges: impl Iterator<Item = (u16, u16)>) -> Self {
        let mut spans = Vec::new();
        for (first, last) in ranges {
            if first <= 1 && last == u16::MAX {
                return Self::Kernel;
            }
            spans.push((first.max(1), last));
        }
        spans.sort_unstable();
        let mut ports = Vec::new();
        let mut end = 0u16;
        for (first, last) in spans {
            if last > end {
                ports.extend(first.max(end + 1)..=last);
                end = last;
            }
        }
        if ports.len() == usize::from(u16::MAX) {
            Self::Kernel
        } else {
            Self::Granted(ports)
        }
    }

    /// Rotate the unique permitted ports to a randomized starting point. Virtual
    /// providers use a repeatable seed so their calls also reproduce on replay.
    pub fn candidates(self, seed: u64) -> impl Iterator<Item = u16> {
        let (single, ports) = match self {
            Self::Kernel => (Some(0), Vec::new()),
            Self::Granted(mut ports) => {
                if !ports.is_empty() {
                    let start = (seed % ports.len() as u64) as usize;
                    ports.rotate_left(start);
                }
                (None, ports)
            }
        };
        single.into_iter().chain(ports)
    }

    pub fn bind<T>(self, mut bind: impl FnMut(u16) -> std::io::Result<T>) -> std::io::Result<T> {
        use std::hash::BuildHasher;
        if matches!(self, Self::Kernel) {
            return bind(0);
        }
        let seed = std::collections::hash_map::RandomState::new().hash_one(());
        for port in self.candidates(seed) {
            match bind(port) {
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                other => return other,
            }
        }
        Err(std::io::Error::from_raw_os_error(libc::EADDRINUSE))
    }
}
