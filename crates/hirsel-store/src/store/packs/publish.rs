//! Writing a pack into a generation.
use super::super::hpack::{Pack, Put};
use super::{Entry, Listed, Packs, SUFFIX, TMP, make_dir, stamp};
use std::fs;
use std::io;
use std::time::SystemTime;

impl Packs {
    /// Write one pack to the active generation and return that generation and
    /// the pack's allocated bytes. This process maps the pack before any
    /// other can retire its generation, so what it published stays readable
    /// to it until it settles, as what it read does (`list_packs`): a staged
    /// link reads objects its pre-emission committed long before.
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

    /// Write `entries` as the pack `stamp` of `generation`, returning its
    /// allocated bytes and, when `map`, the pack mapped before it is renamed
    /// in. A generation removed meanwhile drops the pack from the store, a
    /// cache, but not from the mapping.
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
            let allocated = {
                let mut file = fs::File::create_new(&staged)?;
                super::super::commit_work::write_pack(&mut file, &self.key, entries)?;
                hirsel_host_tools::drop_page_cache(&file);
                if map {
                    pack = Pack::open(&file, &staged, &self.key)?;
                }
                std::os::unix::fs::MetadataExt::blocks(&file.metadata()?) * 512
            };
            #[expect(clippy::disallowed_methods, reason = "checksummed cache pack")]
            fs::rename(&staged, self.path(generation, stamp))?;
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
