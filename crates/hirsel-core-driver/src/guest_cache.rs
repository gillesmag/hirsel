//! Accepted PACK-3 guest adapters kept by one compiler designation.
use crate::{CheckRequest, ContentHash, Driver, ExportSelection, LibraryInput, Meter};
use hirsel_core_ids::encoding;
use hirsel_core_ir::{FuncId, Module};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const DOMAIN: &str = "hirsel.guest-checked-image.v1";
const RECORD: &str = "adapter";
const DIGEST_BYTES: u64 = 32;

/// One guest lookup. The supervisor owns both directories and promotes
/// complete entries after the worker finishes.
pub struct GuestCache {
    accepted: PathBuf,
    staged: PathBuf,
    limit: u64,
    key: ContentHash,
}

impl GuestCache {
    pub fn new(
        directories: (PathBuf, PathBuf),
        limit: u64,
        driver: &Driver,
        request: &mut CheckRequest,
        selection: &ExportSelection,
        signature: ContentHash,
        meter: &mut Meter,
    ) -> io::Result<Self> {
        if limit <= DIGEST_BYTES || !matches!(request.library, LibraryInput::Sources) {
            return Err(io::Error::other("guest checked image unavailable"));
        }
        // The check on a miss must consume the same bytes as this lookup.
        request.capture_sources()?;
        request.inputs.normalise(request.manifest.as_deref());
        let (sources, _) = crate::checked::capture(request, meter)?;
        let environment =
            crate::reuse::environment(&request.inputs, driver.compiler.0, driver.schema_limits)?;
        let policy: Vec<_> = request
            .inputs
            .packages
            .iter()
            .filter_map(|package| {
                let namespace = package.namespace.as_ref()?;
                Some((
                    &package.package,
                    &namespace.authority,
                    &namespace.published_bindings,
                ))
            })
            .collect();
        let closure = crate::encode(&(
            DOMAIN,
            crate::host::HOST_TARGET.triple(),
            environment,
            &request.entry,
            crate::program_exports::declared(request),
            policy,
            selection,
            signature,
        ))?;
        let key = crate::checked::snapshot(&closure, &sources, |source| source.3)?;
        Ok(Self {
            accepted: directories.0,
            staged: directories.1,
            limit,
            key,
        })
    }

    pub fn load(&self, meter: &mut Meter) -> Option<(Module, FuncId)> {
        let code = self.read();
        meter.finish(if code.is_some() {
            "module/checked-cache hit"
        } else {
            "module/checked-cache miss"
        });
        code
    }

    fn read(&self) -> Option<(Module, FuncId)> {
        self.read_at(&self.accepted)
    }

    fn read_at(&self, root: &Path) -> Option<(Module, FuncId)> {
        let file = File::open(root.join(self.key.to_string()).join(RECORD)).ok()?;
        if file.metadata().ok()?.len() > self.limit {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(self.limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > self.limit {
            return None;
        }
        let (digest, payload) = bytes.split_first_chunk::<32>()?;
        let expected = ContentHash::of_parts(DOMAIN, [&self.key.0[..], payload]);
        if expected.0 != *digest {
            return None;
        }
        crate::decode(payload)
    }

    /// Stage only successful, admitted, constant-bound code. Failure to keep
    /// an optional image leaves the current evaluation unaffected, and is
    /// recorded on `meter` rather than silently discarded.
    pub fn stage(&self, code: &(Module, FuncId), meter: &mut Meter) {
        if self.write(code).is_err() {
            meter.finish("module/checked-cache stage-failed");
        }
    }

    fn write(&self, code: &(Module, FuncId)) -> io::Result<()> {
        let length = encoding::fixed_size(code)?;
        if length > self.limit - DIGEST_BYTES {
            return Ok(());
        }
        let payload = crate::encode(code)?;
        let digest = ContentHash::of_parts(DOMAIN, [&self.key.0[..], &payload]);
        let entry = self.staged.join(self.key.to_string());
        match fs::create_dir(&entry) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if self.read_at(&self.staged).is_some() {
                    return Ok(());
                }
                let _ = fs::remove_dir_all(&entry);
                fs::create_dir_all(&entry)?;
            }
            Err(error) => return Err(error),
        }
        let write = || -> io::Result<()> {
            let mut temp = tempfile::NamedTempFile::new_in(&entry)?;
            {
                let mut file = BufWriter::new(temp.as_file_mut());
                file.write_all(&digest.0)?;
                file.write_all(&payload)?;
                file.flush()?;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "checksummed guest adapter cache; torn write fails digest on read"
            )]
            temp.persist(entry.join(RECORD))
                .map_err(|error| error.error)?;
            Ok(())
        };
        let result = write();
        if result.is_err() {
            let _ = fs::remove_dir_all(&entry);
        }
        result
    }
}
