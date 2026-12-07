use crate::origin::Origin;
use crate::package_content::{ARCHIVE_LIMIT, Id, PackageArchive, Root};
use crate::package_files::{FileId, walk};
use crate::package_manifest::SourceLocation;
use crate::registry::{Registry, RegistryState};
use hirsel_pkg::package_store::PackageStore;
pub(crate) use hirsel_pkg::package_store::{
    Entry, Libraries, Transport, decode, fetch_https, trace_work,
};
use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};

/// The package cache and the source acquisition state shared by one command.
#[derive(Clone)]
pub struct PackageSources {
    pub cache: PackageStore,
    pub transport: Transport,
    pub session: crate::package_git::Session,
    registry: RegistryState,
}

impl PackageSources {
    pub fn new(path: Option<PathBuf>) -> Result<Self, &'static str> {
        Self::with_transport(path, Transport::online())
    }

    pub fn with_transport(
        path: Option<PathBuf>,
        transport: Transport,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            cache: PackageStore::new(path)?,
            transport,
            session: crate::package_git::Session::default(),
            registry: RegistryState::default(),
        })
    }

    pub fn with_temporary_cache(mut self, scratch: PathBuf) -> Self {
        self.cache = self.cache.with_temporary_cache(scratch);
        self
    }

    pub fn bind_registry(
        mut self,
        cli: hirsel_config_schema::launch::Assignments,
    ) -> Result<Self, String> {
        self.registry.bind(cli)?;
        Ok(self)
    }

    pub fn with_frame_workers(&self, frame_workers: usize) -> Self {
        let mut sources = self.clone();
        sources.registry.frame_workers = Some(frame_workers);
        sources
    }

    pub fn registry(&self) -> Registry<'_> {
        Registry::new(&self.cache, &self.transport, &self.registry)
    }
}

pub struct Frame<'a> {
    pub id: &'a Id,
    pub root: Root,
    pub carrier: &'a Id,
    pub origin: &'a Origin,
    /// The nearest logged floor on the path from the carrier, if any.
    pub floor: Option<&'a Id>,
}

impl PackageSources {
    /// Fetches `source`'s bundle for `id` pinned to `pin`, verifies it and admits every entry.
    /// Each source contacted, nested ones a git snapshot declares included, joins `fetched`.
    pub(crate) fn fetch(
        &self,
        directory: &File,
        id: &Id,
        pin: Root,
        source: &SourceLocation,
        fetched: &mut BTreeSet<String>,
    ) -> Result<(PackageArchive, Option<FileId>), Box<dyn std::error::Error>> {
        if self.transport.is_offline() {
            return Err("--offline does not fetch".into());
        }
        let spelling = source.to_string();
        let (archive, identity) = match source {
            SourceLocation::Archive(path) => {
                let file = walk(directory, Path::new(path))
                    .and_then(|file| file.read_vec(ARCHIVE_LIMIT))
                    .map_err(|error| {
                        format!(
                            "{id}: {source} {}",
                            error.explain("workspace", "a regular file")
                        )
                    })?;
                (decode(id, pin, &spelling, file.0)?, Some(file.1))
            }
            SourceLocation::Url(url) => {
                let (archive, _) =
                    fetch_https(&self.transport, url, &mut |_| Ok(()), &format!("{id}: "))?;
                archive.expect_root(id, pin, &spelling)?;
                (archive, None)
            }
            SourceLocation::Registry(origin) => {
                let client = self.registry().package(&id.name, Some(origin))?;
                let replay = self
                    .registry()
                    .status_for(
                        &client,
                        crate::registry_fetch::now()
                            .map_err(|e| -> Box<dyn std::error::Error> { e })?,
                        None,
                    )
                    .map_err(|e| -> Box<dyn std::error::Error> { e })?;
                let library = client
                    .frame(&replay, id, pin, |_| Ok(()))
                    .map_err(|error| -> Box<dyn std::error::Error> { error })?;
                (
                    PackageArchive {
                        head: pin,
                        entries: [(pin, library)].into(),
                        docs: None,
                    },
                    None,
                )
            }
            SourceLocation::Git(git) => {
                let mut budget = crate::package_git::Budget::new(format!("{id}: {spelling}"));
                let acquired = crate::package_git::packer::pack_commit(
                    self,
                    &self.session,
                    &mut budget,
                    id,
                    pin,
                    git,
                )?;
                fetched.extend(acquired.fetched);
                (acquired.archive, None)
            }
        };
        self.cache
            .install(&archive)
            .and_then(|()| self.cache.record(&spelling, pin))
            .map_err(|error| format!("{id}: admitting {source}: {error}\n  cache: partial"))?;
        fetched.insert(spelling);
        Ok((archive, identity))
    }
}
