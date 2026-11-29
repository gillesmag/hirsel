use std::{io, path::PathBuf};

pub struct InstalledPackages(pub PathBuf);

impl InstalledPackages {
    /// A toolchain package other than std, from `core-packages/<name>-<major>.hpkg`. Its
    /// bindings must be exactly the toolchain bindings the toolchain names for it.
    pub fn read(
        id: &crate::package_content::Id,
        locate: impl FnOnce() -> io::Result<Option<Self>>,
    ) -> io::Result<crate::package_content::Content> {
        use crate::package_content::{PackageArchive, check_identity, toolchain_bindings};

        let expected = toolchain_bindings(id)
            .ok_or_else(|| io::Error::other(format!("the toolchain supplies no {id}")))?;
        let installed = locate()?
            .ok_or_else(|| io::Error::other(format!("{id} requires an installed toolchain")))?;
        let path = installed.0.join(format!("{}-{}.hpkg", id.name, id.major));
        let mut archive = PackageArchive::open(&path, true)
            .map_err(|error| io::Error::other(format!("installed {id}: {error}")))?;
        let content = archive.entries.remove(&archive.head).unwrap().content;
        check_identity(id, archive.head, &content.id).map_err(io::Error::other)?;
        if content.edges() != expected {
            let names: Vec<String> = expected.keys().map(ToString::to_string).collect();
            return Err(io::Error::other(format!(
                "installed {id} must bind {}",
                names.join(" and ")
            )));
        }
        Ok(content)
    }
}
