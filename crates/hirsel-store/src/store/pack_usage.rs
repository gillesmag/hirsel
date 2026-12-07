use super::{Pack, Packs, hpack, present};
use crate::store::kind;
use std::io;
use std::os::unix::fs::MetadataExt;

impl Packs {
    pub(crate) fn usage(&self, generation: u64) -> io::Result<crate::store::collect::Generation> {
        let mut usage = crate::store::collect::Generation::default();
        for stamp in self.stamps(generation)? {
            let path = self.path(generation, &stamp);
            let Some(file) = present(hpack::open(&path))? else {
                continue;
            };
            usage.packs += 1;
            usage.allocated_bytes += file.metadata()?.blocks() * 512;
            let Some(pack) = Pack::open(&file, &path, &self.key)? else {
                continue;
            };
            for at in 0..pack.rows() {
                let row = pack.row(at);
                let kind = match row.kind {
                    kind::RECORD => "record",
                    kind::HEAD => "head",
                    kind::IR => "ir",
                    kind::SELECTION => "selection",
                    kind::BLOB => "blob",
                    kind::DEPOT => "depot",
                    7 => "body",
                    8 => "annex",
                    9 => "group",
                    10 => "recipe",
                    11 => "foreign_archive",
                    12 => "value",
                    _ => "unknown",
                };
                let origin = pack.origin(at);
                let origin = if origin == hpack::LOCAL {
                    "local".into()
                } else {
                    hirsel_core_ids::hex::encode(&origin)
                };
                for bucket in [
                    usage.by_kind.entry(kind.into()).or_default(),
                    usage.by_origin.entry(origin).or_default(),
                ] {
                    bucket.entries += 1;
                    bucket.bytes += u64::from(row.stored);
                }
            }
        }
        Ok(usage)
    }
}
