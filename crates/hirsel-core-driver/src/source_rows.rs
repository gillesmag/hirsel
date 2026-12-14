//! The rows a native source map is built from and the digests a reach
//! record keys them by.
use crate::{CheckProduct, ModuleId, SourceId};
use hirsel_core_ids::{ContentHash, DefPath};
use std::collections::BTreeMap;
use std::io;

/// One native item's place in the source snapshot.
pub struct SourceRow<'p> {
    pub(crate) path: &'p DefPath,
    pub(crate) module: ModuleId,
    pub(crate) source: SourceId,
    pub(crate) file_offset: u32,
}

/// What a source map rests on besides the image (which the record's key
/// names) and its items: each request file's occurrence, module, name and
/// text. Equal files give each item the same file and offset.
pub(crate) fn files_digest(product: &CheckProduct) -> io::Result<ContentHash> {
    let files: Vec<_> = product
        .files
        .iter()
        .map(|f| (f.file, f.module, &f.logical, f.source))
        .collect();
    hirsel_core_ids::encoding::key("hirsel.core-reach-files.v2", &files)
}

/// The digest of the source map `source_map(rows)` builds: each item's path,
/// file and offset, and each file's name and text. A request file's text is
/// its bytes' hash; an image file's is the image's.
pub fn sources_digest(product: &CheckProduct, rows: &[SourceRow<'_>]) -> io::Result<ContentHash> {
    let mut files = BTreeMap::new();
    for row in rows {
        if files.contains_key(&row.source) {
            continue;
        }
        let file = match product.files.iter().find(|file| file.file == row.source) {
            Some(file) => (file.logical.clone(), file.source),
            None => {
                let file = product.image.as_ref().unwrap().native_source(row.source)?;
                (file.logical, file.digest)
            }
        };
        files.insert(row.source, file);
    }
    let rows: Vec<_> = rows
        .iter()
        .map(|r| (r.path, r.source, r.file_offset))
        .collect();
    hirsel_core_ids::encoding::key(
        "hirsel.core-source-map.v3",
        &(rows, files.into_iter().collect::<Vec<_>>()),
    )
}
