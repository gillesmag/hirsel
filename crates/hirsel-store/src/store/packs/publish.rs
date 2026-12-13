use super::super::hpack::verified::{self, FileId};
use super::super::hpack::{Pack, Put};
use super::{Entry, Listed, Packs, SUFFIX, TMP, make_dir, stamp};
use std::fs;
use std::io;
use std::time::SystemTime;

impl Packs {
    /// Maps the pack before another process can retire its generation.
    pub(super) fn publish_pack(&mut self, entries: Vec<Put<Entry>>) -> io::Result<(u64, u64)> {
        make_dir(&self.root.join(TMP))?;
        let active = match self.generations()?.last() {
            Some(&active) => active,
            None => {
                make_dir(&self.generation(0))?;
                0
            }
        };
        let stamp = stamp(SystemTime::now())?;
        let (allocated, pack) = self.write(active, &stamp, entries, true)?;
        if let Some(pack) = pack {
            self.packs.insert(
                0,
                Listed {
                    generation: active,
                    stamp,
                    pack,
                },
            );
            self.visible += 1;
        }
        Ok((active, allocated))
    }

    pub(super) fn write(
        &self,
        generation: u64,
        stamp: &str,
        entries: Vec<Put<Entry>>,
        map: bool,
    ) -> io::Result<(u64, Option<Pack>)> {
        let staged = self.root.join(TMP).join(format!("{stamp}{SUFFIX}"));
        let mut pack = None;
        let written: io::Result<u64> = (|| {
            let mut file = fs::File::create_new(&staged)?;
            super::super::commit_work::write_pack(&mut file, &self.key, entries)?;
            hirsel_host_tools::drop_page_cache(&file);
            if map {
                pack = Pack::open(&file, &staged, &self.key)?.ok();
            }
            let allocated = std::os::unix::fs::MetadataExt::blocks(&file.metadata()?) * 512;
            let target = self.path(generation, stamp);
            #[expect(clippy::disallowed_methods, reason = "checksummed cache pack")]
            fs::rename(&staged, &target)?;
            if pack.is_some() {
                let file = FileId::of(&file.metadata()?);
                verified::renamed(&staged, &target, file, &self.key);
            }
            Ok(allocated)
        })();
        match written {
            Ok(allocated) => Ok((allocated, pack)),
            Err(error) => {
                let _ = fs::remove_file(&staged);
                match error.kind() {
                    io::ErrorKind::NotFound => Ok((0, pack)),
                    _ => Err(error),
                }
            }
        }
    }
}
