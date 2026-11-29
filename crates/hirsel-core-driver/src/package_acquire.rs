use hirsel_pkg::{
    package_content::{ARCHIVE_LIMIT, Id, PackageArchive, Root},
    package_files::{FileId, walk},
    package_manifest::SourceLocation,
    package_store::{PackageStore, decode, fetch_https},
};
use std::{collections::BTreeSet, fs::File, path::Path};
/// Fetches `source`'s bundle for `id` pinned to `pin`, verifies it and admits every entry.
/// Each source contacted, nested ones a git snapshot declares included, joins `fetched`.
pub(crate) fn fetch(
    store: &PackageStore,
    directory: &File,
    id: &Id,
    pin: Root,
    source: &SourceLocation,
    fetched: &mut BTreeSet<String>,
) -> Result<(PackageArchive, Option<FileId>), Box<dyn std::error::Error>> {
    if store.transport.is_offline() {
        return Err("--frozen does not fetch".into());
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
                fetch_https(&store.transport, url, &mut |_| Ok(()), &format!("{id}: "))?;
            archive.expect_root(id, pin, &spelling)?;
            (archive, None)
        }
        SourceLocation::Registry(origin) => {
            let client = store.registry(&id.name, Some(origin))?;
            let replay = store
                .status_for(
                    &client,
                    hirsel_pkg::registry_fetch::now()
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
                },
                None,
            )
        }
        SourceLocation::Git(git) => {
            let mut budget = hirsel_pkg::package_git::Budget::new(format!("{id}: {spelling}"));
            let acquired =
                crate::git_package::pack_commit(store, &store.session, &mut budget, id, pin, git)?;
            fetched.extend(acquired.fetched);
            (acquired.archive, None)
        }
    };
    store
        .install(&archive)
        .map_err(|error| format!("{id}: admitting {source}: {error}\n  cache: partial"))?;
    fetched.insert(spelling);
    Ok((archive, identity))
}
