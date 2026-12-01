//! The source module service and its designation-local PACK-1 admissions.
use super::{Designation, Input, Reply, refusal};
use crate::{Limit, Refusal, worker};
use hirsel_core_ids::ContentHash;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::AtomicBool;

pub const WORKER: &str = "__compile-source-module";
/// Off by default. When the host process has this variable, the module
/// worker writes its `Meter` stages to the path it names (Slice 0
/// measurement); nothing reads it back.
pub const METRICS: &str = "HIRSEL_MODULE_METRICS";

pub struct Submission<'a> {
    pub signature: ContentHash,
    pub path: &'a str,
    pub export: &'a str,
    pub source: &'a str,
    pub archive: &'a [u8],
}

impl<'a> Submission<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (signature, rest) = bytes.split_first_chunk::<32>()?;
        let mut input = Input(rest);
        let path = input.text()?;
        let export = input.text()?;
        let source = input.text()?;
        Some(Self {
            signature: ContentHash(*signature),
            path,
            export,
            source,
            archive: input.0,
        })
    }
}

pub struct Diagnostic {
    pub file: String,
    pub line: u64,
    pub column: u64,
    pub message: String,
}

impl Diagnostic {
    pub fn encode(rows: &[Self], limit: usize) -> Result<Vec<u8>, Refusal> {
        let mut reply = Reply {
            bytes: Vec::new(),
            limit,
        };
        reply.count(rows.len())?;
        for row in rows {
            reply.text(&row.file)?;
            reply.write(&row.line.to_le_bytes())?;
            reply.write(&row.column.to_le_bytes())?;
            reply.text(&row.message)?;
        }
        Ok(reply.bytes)
    }
}

impl Designation {
    /// Open the exact bytes admitted by this designation. The loader supplies its own pool.
    pub fn admitted_module(
        &self,
        key: ContentHash,
        digest: ContentHash,
    ) -> std::io::Result<Option<File>> {
        let Some(bound) = self.bound.lock().unwrap().clone() else {
            return Ok(None);
        };
        let path = bound._scratch.path().join(format!("{key}-{digest}"));
        match File::open(path) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn admit_module_input(&self, bytes: usize) -> Result<(), (u64, Vec<u8>)> {
        if bytes as u64 > self.bounds.max_raw_content_bytes {
            Err(refusal(Refusal::Limit(Limit::Input)))
        } else {
            Ok(())
        }
    }

    pub fn compile_module(&self, input: &[u8], cancelled: &AtomicBool) -> (u64, Vec<u8>) {
        self.compile(input, cancelled).unwrap_or_else(refusal)
    }

    fn compile(&self, input: &[u8], cancelled: &AtomicBool) -> Result<(u64, Vec<u8>), Refusal> {
        if input.len() as u64 > self.bounds.max_raw_content_bytes {
            return Err(Refusal::Limit(Limit::Input));
        }
        let bound = self.service().map_err(crate::unavailable)?;
        let result = worker::run_module(
            &bound.service,
            input.len() as u64,
            cancelled,
            WORKER,
            bound.service.caps,
            self.bounds.diagnostics_bytes,
            |out| {
                out.write_all(&self.bounds.max_raw_content_bytes.to_le_bytes())?;
                out.write_all(&(self.bounds.diagnostics_bytes as u64).to_le_bytes())?;
                out.write_all(input)
            },
        )?;
        match result.status.code() {
            Some(0) => {}
            Some(1) => return Ok((11, result.bytes)),
            Some(5) => return Err(Refusal::Limit(Limit::Output)),
            Some(2) => {
                return Err(Refusal::Unsupported(
                    String::from_utf8_lossy(&result.diagnostics).into_owned(),
                ));
            }
            Some(3) => {
                return Err(Refusal::Unavailable(
                    String::from_utf8_lossy(&result.diagnostics).into_owned(),
                ));
            }
            Some(4) => return Err(Refusal::Limit(Limit::Input)),
            _ => {
                return Err(Refusal::Internal(format!(
                    "module worker ended with {}",
                    result.status
                )));
            }
        }
        let module = hirsel_mod::Module::parse(&result.bytes)
            .map_err(|error| Refusal::Internal(format!("module worker reply: {error:?}")))?;
        let entry = module
            .entries()
            .find(|e| e.role == hirsel_mod::EntryRole::Callable)
            .ok_or_else(|| Refusal::Internal("missing compiled export".into()))?;
        let key = module.header.key();
        let digest = hirsel_mod::digest(&result.bytes);
        let mut used = bound.admitted_bytes.lock().unwrap();
        let path = bound._scratch.path().join(format!("{key}-{digest}"));
        if !path.try_exists().map_err(crate::unavailable)? {
            let size = result.bytes.len() as u64;
            if size > self.bounds.output_bytes - *used {
                return Err(Refusal::Limit(Limit::Output));
            }
            let mut tmp = tempfile::NamedTempFile::new_in(bound._scratch.path())
                .map_err(crate::unavailable)?;
            tmp.write_all(&result.bytes).map_err(crate::unavailable)?;
            tmp.persist(path).map_err(crate::unavailable)?;
            *used += size;
        }
        Ok((0, [key.0, digest.0, entry.identity.0].concat()))
    }
}
