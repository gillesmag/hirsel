//! Directory notifications wake the supervisor. The metadata edit selector
//! and the compiler's digest of the captured bytes have separate lifetimes.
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

pub(crate) type Names = BTreeMap<OsString, Wake>;

use crate::host::dev_watch as platform;

pub(super) struct Watch(platform::Watch);

impl Watch {
    pub(super) fn open<'a>(
        files: impl Iterator<Item = &'a PathBuf>,
        missing: bool,
    ) -> io::Result<Self> {
        let mut dirs = BTreeMap::<PathBuf, Names>::new();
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
                let names = dirs.entry(parent.to_owned()).or_default();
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

    pub(super) fn wait(&mut self, timeout: Duration) -> io::Result<Wake> {
        self.0.wait(timeout)
    }
}
