use super::*;
use std::borrow::Cow;

/// The ISAs one object compiles with: its module's, the cached System V CIE
/// template, and for dev code the backtracking fallback of [`define`].
/// Optimized code uses backtracking alone.
#[derive(Clone)]
pub(super) struct Isas {
    pub module: cranelift_codegen::isa::OwnedTargetIsa,
    pub fallback: Option<cranelift_codegen::isa::OwnedTargetIsa>,
    pub cie: gimli::write::CommonInformationEntry,
}

thread_local! {
    /// This thread's ISAs and function scratch, kept across the objects it
    /// emits. An ISA is a function of its target and optimization alone, and
    /// every use of the scratch clears it first, so an object is the same
    /// bytes whichever thread, and after whichever objects, emits it.
    pub(super) static REUSED: std::cell::RefCell<Reused> = Default::default();
}

#[derive(Default)]
pub(super) struct Reused {
    isas: Vec<((Target, bool), Isas)>,
    pub scratch: Option<Compilation>,
}

pub(super) fn reused_isas(target: Target, optimize: bool) -> Result<Isas> {
    let key = (target, optimize);
    let held = REUSED.with_borrow(|reused| {
        reused
            .isas
            .iter()
            .find(|(held, _)| *held == key)
            .map(|(_, isas)| isas.clone())
    });
    if let Some(isas) = held {
        return Ok(isas);
    }
    let module = isa(target, optimize, !optimize)?;
    let cie = crate::unwind::systemv_cie(&*module)?;
    let isas = Isas {
        module,
        fallback: if optimize {
            None
        } else {
            Some(isa(target, false, false)?)
        },
        cie,
    };
    REUSED.with_borrow_mut(|reused| reused.isas.push((key, isas.clone())));
    Ok(isas)
}

/// Reuses target ISAs, the System V CIE template, and Cranelift compilation
/// scratch across a worker batch of instances without per-instance TLS churn.
pub struct BatchEmitter {
    target: Target,
    isas: Isas,
    scratch: Option<Compilation>,
}

impl BatchEmitter {
    /// Release this thread's retained Cranelift compilation scratch between
    /// compilation and linking so its buffers do not sit resident beside `ld.lld`.
    pub fn clear_thread_scratch() {
        REUSED.with_borrow_mut(|reused| {
            reused.scratch = None;
        });
    }

    pub fn new(target: &str, optimize: bool) -> Result<Self> {
        let target = Target::from_triple(target)
            .ok_or_else(|| Error::Target(format!("{target}: not a Hirsel target")))?;
        let isas = reused_isas(target, optimize)?;
        let scratch = REUSED.with_borrow_mut(|reused| reused.scratch.take());
        Ok(Self {
            target,
            isas,
            scratch,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_instance(
        &mut self,
        input: Cow<'_, c::Module>,
        symbols: &[String],
        layouts: &[hirsel_core_layout::RecipeRow],
        debug_lines: bool,
        object_key: hirsel_core_ids::ContentHash,
        observe_charge: bool,
        hooks: TestHooks,
        cache: &mut dyn CleanupObjects,
    ) -> Result<Object> {
        emit_with(
            input,
            symbols,
            layouts,
            self.target,
            &self.isas,
            debug_lines,
            object_key,
            hooks,
            observe_charge,
            Some(cache),
            &(),
            &mut self.scratch,
        )
    }
}

impl Drop for BatchEmitter {
    fn drop(&mut self) {
        if let Some(scratch) = self.scratch.take() {
            REUSED.with_borrow_mut(|reused| reused.scratch = Some(scratch));
        }
    }
}
