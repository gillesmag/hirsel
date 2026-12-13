mod compute;
pub use compute::{
    C_STACK_BYTES, CallGraph, ENGINE_FRAME_BYTES, ENGINE_SLOT_BYTES, ENGINE_STACK_BUDGET,
    EngineStack, StackRefusal, StackStep, check_compute_abi, check_compute_exports,
    check_compute_packet_fixture_abi, compute_descriptor,
};
mod admission;
mod imports;

pub use admission::{CheckedModule, Export, admit};
pub use hirsel_core_layout::abi_layout::contained_v3::Lane;
pub use imports::{Bindings, ImportRow, Lanes};
pub use wasmparser::{ExternalKind, ValType};

use wasmtime::{Engine, Result};

/// Configure the precompiler for a target and its Cranelift ISA baseline.
///
/// # Safety
/// The supplied flags must be valid for the target and supported by every host
/// that will run artifacts built by this engine.
pub unsafe fn engine(
    target: &str,
    cranelift_features: impl IntoIterator<Item = &'static str>,
) -> Result<Engine> {
    let mut config = super::engine_config();
    config.target(target)?.cranelift_nan_canonicalization(true);
    for feature in cranelift_features {
        // SAFETY: The caller guarantees the flags are valid for the target.
        unsafe { config.cranelift_flag_enable(feature) };
    }
    Engine::new(&config)
}

pub fn precompile<T>(engine: &Engine, module: &CheckedModule<'_, T>) -> Result<Vec<u8>> {
    engine.precompile_module(module.bytes)
}
