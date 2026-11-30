use crate::package_content::{
    ARCHIVE_LIMIT, Content, Id, PackageArchive, Sha256Writer, archive_file, check_identity,
    toolchain_bindings,
};
use std::{
    collections::BTreeMap,
    io::{self, Read, Seek, Write},
    path::PathBuf,
};

#[derive(Default)]
pub struct PackageCache(BTreeMap<Id, ([u8; 32], Content)>);

struct HashReader<'a> {
    file: std::fs::File,
    digest: &'a mut Sha256Writer,
}

impl Read for HashReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(bytes)?;
        self.digest.write_all(&bytes[..n])?;
        Ok(n)
    }
}

pub struct InstalledPackages(pub PathBuf);

impl InstalledPackages {
    /// A toolchain package other than std, from `core-packages/<name>-<major>.hpkg`. Its
    /// bindings must be exactly the toolchain bindings the toolchain names for it.
    pub fn read(
        id: &crate::package_content::Id,
        locate: impl FnOnce() -> io::Result<Option<Self>>,
    ) -> io::Result<crate::package_content::Content> {
        Self::read_cached(id, locate, None)
    }

    pub fn read_cached(
        id: &Id,
        locate: impl FnOnce() -> io::Result<Option<Self>>,
        cache: Option<&mut PackageCache>,
    ) -> io::Result<Content> {
        let expected = toolchain_bindings(id)
            .ok_or_else(|| io::Error::other(format!("the toolchain supplies no {id}")))?;
        let installed = locate()?
            .ok_or_else(|| io::Error::other(format!("{id} requires an installed toolchain")))?;
        let path = installed.0.join(format!("{}-{}.hpkg", id.name, id.major));
        let mut file = archive_file(&path, ARCHIVE_LIMIT)
            .map_err(|e| io::Error::other(format!("installed {id}: {}: {e}", path.display())))?;
        let error =
            |e: String| io::Error::other(format!("installed {id}: {}: {e}", path.display()));
        if let Some((prior, content)) = cache.as_deref().and_then(|c| c.0.get(id)) {
            let mut digest = Sha256Writer::default();
            let n = io::copy(&mut (&mut file).take(ARCHIVE_LIMIT as u64 + 1), &mut digest)
                .map_err(|e| error(e.to_string()))?;
            if n <= ARCHIVE_LIMIT as u64 && digest.finish() == *prior {
                return Ok(content.clone());
            }
            file.rewind().map_err(|e| error(e.to_string()))?;
        }
        let mut digest = Sha256Writer::default();
        let (mut archive, _) = if cache.is_some() {
            PackageArchive::read(
                HashReader {
                    file,
                    digest: &mut digest,
                },
                true,
            )
        } else {
            PackageArchive::read(file, true)
        }
        .map_err(error)?;
        let content = archive.entries.remove(&archive.head).unwrap().content;
        check_identity(id, archive.head, &content.id).map_err(io::Error::other)?;
        if content.edges() != expected {
            let names: Vec<String> = expected.keys().map(ToString::to_string).collect();
            return Err(io::Error::other(format!(
                "installed {id} must bind {}",
                names.join(" and ")
            )));
        }
        if let Some(cache) = cache {
            cache
                .0
                .insert(id.clone(), (digest.finish(), content.clone()));
        }
        Ok(content)
    }
}
