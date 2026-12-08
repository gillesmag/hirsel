//! Deferred std input custody through native generation.
use super::*;
use crate::native::object_product::{LinkRange, Spool};
use std::path::Path;

pub(super) struct Code {
    bytes: LinkRange,
    pub(super) alias: ContentHash,
}

impl Code {
    pub(super) fn stage(spool: &Spool, code: &[u8]) -> io::Result<Self> {
        Ok(Self {
            bytes: spool.put(code, crate::store::checksum(code))?,
            alias: crate::native::debug_alias(code),
        })
    }

    pub(super) fn read(&self) -> io::Result<Vec<u8>> {
        self.bytes.read()
    }
}

pub(super) struct Deferred<'a> {
    pub(super) path: &'a Path,
    pub(super) module: usize,
    pub(super) parts: Vec<(StdPart, Code)>,
    pub(super) failure: Option<io::Error>,
    pub(super) spool: Spool,
}

impl hirsel_llvm_lazy::Held for Deferred<'_> {
    fn scratch_directory(&self) -> Option<&Path> {
        Some(self.path)
    }

    fn stage_deferred(&mut self, name: &str, strong: bool, code: &[u8]) -> bool {
        if self.failure.is_none() {
            let staged = Code::stage(&self.spool, code);
            match staged {
                Ok(code) => self.parts.push((
                    StdPart {
                        name: name.into(),
                        strong,
                        module: self.module,
                    },
                    code,
                )),
                Err(error) => self.failure = Some(error),
            }
        }
        true
    }
}

pub(super) fn generate<'a>(
    profile: hirsel_core_ids::CodegenProfile,
    codes: impl Iterator<Item = &'a Code>,
    directory: &Path,
    target: hirsel_core_layout::Target,
    emit: &impl Fn(String) -> NativeStop,
    mut each: impl FnMut(usize, &[u8]) -> Result<(), NativeStop>,
) -> Result<(), NativeStop> {
    let codes: Vec<_> = codes.collect();
    let lengths: Vec<_> = codes.iter().map(|code| code.bytes.len()).collect();
    let read = |index: usize, bytes: &mut [u8]| codes[index].bytes.read_into(bytes).is_ok();
    let mut at = 0;
    let mut stopped = Ok(());
    let mut deliver = |object: &[u8]| {
        if stopped.is_ok() {
            stopped = each(at, object);
            at += 1;
        }
    };
    hirsel_llvm_lazy::generate_parts_into(
        profile,
        &lengths,
        &read,
        target,
        hirsel_guard::jobs() as u32,
        directory,
        &mut deliver,
    )
    .map_err(emit)?;
    stopped
}
