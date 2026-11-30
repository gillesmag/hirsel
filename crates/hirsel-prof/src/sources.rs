use hirsel_core_ids::{ContentHash, source};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Places the profiler can read source bytes from on its own host.
#[derive(Clone, Default)]
pub struct SourceRoots {
    pub explicit: Option<PathBuf>,
    pub workspace: BTreeMap<String, PathBuf>,
    pub std: &'static [(&'static str, &'static str)],
    /// A run can snapshot foreign debug sources in the command's source tree.
    pub foreign: Option<PathBuf>,
}

pub(crate) enum Snapshot {
    Lines(Vec<String>),
    Unavailable,
    Stale,
}

impl SourceRoots {
    pub(crate) fn snapshot(&self, file: &str, digest: Option<ContentHash>) -> Snapshot {
        let lines =
            |text: &str| Snapshot::Lines(text.split_inclusive('\n').map(str::to_owned).collect());
        let Some((toolchain, package, relative)) = source::split(file) else {
            return self
                .foreign
                .as_ref()
                .and_then(|root| std::fs::read_to_string(root.join(file)).ok())
                .map_or(Snapshot::Unavailable, |text| lines(&text));
        };
        let Some(digest) = digest else {
            return Snapshot::Unavailable;
        };
        let bytes = self
            .explicit
            .as_ref()
            .and_then(|root| {
                std::fs::read(root.join(file))
                    .or_else(|_| std::fs::read(root.join(relative)))
                    .ok()
            })
            .or_else(|| std::fs::read(self.workspace.get(package)?.join(relative)).ok());
        let bundled = || {
            if toolchain && package == "std@1" {
                let module = relative.strip_suffix(".hirsel")?;
                self.std
                    .iter()
                    .find_map(|&(name, text)| (name == module).then_some(text.as_bytes()))
            } else {
                None
            }
        };
        let Some(bytes) = bytes.as_deref().or_else(bundled) else {
            return Snapshot::Unavailable;
        };
        if ContentHash::of_bytes(bytes) != digest {
            return Snapshot::Stale;
        }
        std::str::from_utf8(bytes)
            .ok()
            .map_or(Snapshot::Unavailable, lines)
    }
}
