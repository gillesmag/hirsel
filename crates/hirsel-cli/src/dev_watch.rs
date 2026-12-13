use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    path::PathBuf,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Wake {
    Timeout,
    File,
    Reconcile,
}

type Names = BTreeMap<OsString, Wake>;

#[derive(Default)]
pub(crate) struct Directory {
    pub(crate) names: Names,
    pub(crate) membership: bool,
}

use crate::host::dev_watch as platform;

pub(in crate::request) struct Watch(platform::Watch);

impl Watch {
    pub(super) fn open<'a>(
        files: impl Iterator<Item = &'a PathBuf>,
        missing: bool,
    ) -> io::Result<Self> {
        Self::register(files, None, missing)
    }

    pub(in crate::request) fn exact<'a>(
        files: impl Iterator<Item = &'a PathBuf>,
        directories: &BTreeSet<PathBuf>,
    ) -> io::Result<Self> {
        Self::register(files, Some(directories), false)
    }

    fn register<'a>(
        files: impl Iterator<Item = &'a PathBuf>,
        directories: Option<&BTreeSet<PathBuf>>,
        missing: bool,
    ) -> io::Result<Self> {
        let mut dirs = BTreeMap::<PathBuf, Directory>::new();
        if let Some(paths) = directories {
            for path in paths {
                dirs.entry(path.clone()).or_default().membership = true;
            }
        }
        let mut todo: Vec<_> = files.cloned().collect();
        let mut links = BTreeSet::new();
        while let Some(path) = todo.pop() {
            for part in path.ancestors() {
                let Some((parent, name)) = part.parent().zip(part.file_name()) else {
                    continue;
                };
                let link = fs::read_link(part).ok();
                let kind = if part != path
                    || link.is_some()
                    || name == hirsel_pkg::package_dir::MANIFEST
                {
                    Wake::Reconcile
                } else {
                    Wake::File
                };
                let directory = dirs.entry(parent.to_owned()).or_default();
                if directories.is_none() {
                    directory.membership = true;
                }
                let names = &mut directory.names;
                names
                    .entry(name.to_owned())
                    .and_modify(|k| *k = kind.max(*k))
                    .or_insert(kind);
                if let Some(link) = link
                    && let Ok(parent) = parent.canonicalize()
                    && links.insert(parent.join(name))
                {
                    // Follow the written target too: canonicalize() alone skips
                    // the intermediate links whose retargeting changes this input.
                    todo.push(parent.join(link));
                }
            }
        }
        platform::Watch::open(dirs, missing).map(Self)
    }

    pub(in crate::request) fn wait(&mut self, timeout: Duration) -> io::Result<Wake> {
        self.0.wait(timeout)
    }
}
