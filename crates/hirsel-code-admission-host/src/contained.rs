//! Target precompilation of an admitted contained module.
use hirsel_code_admission::{AdmissionError, contained::CheckedModule};
use hirsel_core_contained::compile;
use hirsel_core_contained::wasmtime::Engine;
use hirsel_core_layout::{Arch, Target, isa::X86_64_BASE};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

fn engine(target: Target) -> Result<&'static Engine, AdmissionError> {
    static ENGINES: OnceLock<Mutex<BTreeMap<&'static str, &'static Engine>>> = OnceLock::new();
    let mut engines = ENGINES.get_or_init(Default::default).lock().unwrap();
    if let Some(engine) = engines.get(target.triple()) {
        return Ok(engine);
    }
    // SAFETY: These flags select the native backend's baseline for each target.
    let engine = unsafe {
        match target.arch() {
            Arch::X86_64 => compile::engine(target.triple(), X86_64_BASE.cranelift_features()),
            Arch::Aarch64 => compile::engine(target.triple(), []),
        }
    }
    .map_err(|error| AdmissionError::Refused(format!("FFI-15: {error}")))?;
    let engine = &*Box::leak(Box::new(engine));
    engines.insert(target.triple(), engine);
    Ok(engine)
}

pub fn precompile<T>(
    target: Target,
    checked: &CheckedModule<'_, T>,
) -> Result<Vec<u8>, AdmissionError> {
    compile::precompile(engine(target)?, checked)
        .map_err(|error| AdmissionError::Refused(format!("FFI-15: {error}")))
}
