//! LLVM inlining policy for CoreIR definitions and direct callback calls.

use std::collections::BTreeMap;

use super::{empty, sink::Inline};
use hirsel_core_ir::*;

#[derive(Clone)]
struct CallbackRole {
    caller: bool,
    output_loop: bool,
}

/// Inline eligible output loops at calls from small closure-specialized bodies.
#[derive(Clone)]
pub(super) struct CallbackSites(Vec<CallbackRole>);

impl CallbackSites {
    #[cfg(hirsel_lazy_core)]
    pub(super) fn roles(&self) -> impl Iterator<Item = (bool, bool)> + '_ {
        self.0.iter().map(|role| (role.caller, role.output_loop))
    }

    /// The sites of another module whose function `j` is `functions[j]` here.
    #[cfg(hirsel_lazy_core)]
    pub(super) fn project(&self, functions: &[FuncId]) -> Self {
        Self(
            functions
                .iter()
                .map(|f| self.0[f.index()].clone())
                .collect(),
        )
    }

    pub(super) fn new(module: &Module, step_variants: &BTreeMap<FuncId, FuncId>) -> Self {
        Self(
            module
                .functions
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let sig = &module.signatures[f.signature.index()];
                    let caller = f.body.as_ref().is_some_and(|body| body.insts.len() <= 192)
                        && specialized(module, step_variants, FuncId(i as u32));
                    let output_loop = !f.cold
                        && sig.dest.is_some()
                        && sig
                            .params
                            .iter()
                            .any(|p| matches!(p, Param::Value(Ty::Ptr(_))))
                        && sig.params.iter().any(|p| {
                            matches!(
                                p,
                                Param::Address {
                                    place: PlaceTy::Value(Ty::Scalar(_)),
                                    loan: Loan::Mut,
                                }
                            )
                        })
                        && f.body.as_ref().is_some_and(|body| {
                            (257..=1024).contains(&body.insts.len()) && !empty::loop_free(body)
                        });
                    CallbackRole {
                        caller,
                        output_loop,
                    }
                })
                .collect(),
        )
    }

    pub(super) fn should_inline(&self, caller: FuncId, callee: FuncId) -> bool {
        self.0[caller.index()].caller && self.0[callee.index()].output_loop
    }
}

pub(super) fn specialized(
    module: &Module,
    step_variants: &BTreeMap<FuncId, FuncId>,
    function: FuncId,
) -> bool {
    module.code_variants.contains_key(&function) && !step_variants.contains_key(&function)
}

pub(super) fn definition(
    definition: &str,
    module: &Module,
    function: &Function,
    body: &Body,
    batch_steps: bool,
    called_in_loop: bool,
    specialized: bool,
) -> Inline {
    let sig = &module.signatures[function.signature.index()];
    // Inline the reserved ASCII append; `cold fn` (LANG-8) keeps a body out of line.
    // A loop-free callable variant exists only to bind its call site's
    // closure, so it is inlined there unless that site is cold. A variant
    // with a loop amortizes its call and stays out of line. Single-call adapters
    // expose their result staging and cleanup to the caller's optimizer.
    match definition {
        // LANG-8: a cold function is never inlined, wherever it is defined.
        _ if function.cold => Inline::Never,
        "core@1/string/push_char" => Inline::Always,
        "core@1/map/placement" | "core@1/map/probe" => Inline::Always,
        // pivot.rs leaves the recursive sample to the inliner.
        "core@1/list/median3_rec" => Inline::Default,
        "std@1/float/shortest64" | "std@1/float/push_fixed64" => Inline::Always,
        // Small mutable loops, and larger ones a caller runs in a loop, carry their scopes in.
        _ if batch_steps
            && (body.insts.len() <= 256 || (body.insts.len() <= 4096 && called_in_loop))
            && sig.params.iter().any(|p| {
                matches!(p, Param::Address { place, loan: Loan::Mut }
                    if matches!(place, PlaceTy::Value(Ty::Scalar(_)))
                        || matches!(place, PlaceTy::Declared(t) if hirsel_core_ir::roles::carrier(module, *t)))
            })
            && !empty::loop_free(body) =>
        {
            Inline::Always
        }
        _ if batch_steps
            && called_in_loop
            && body.insts.len() <= 96
            && matches!(sig.results.as_slice(), [Ty::Scalar(Scalar::Bool | Scalar::U8 | Scalar::I8)])
            && sig.params.iter().any(|p| matches!(p, Param::Address { loan: Loan::View, .. }))
            && empty::loop_free(body) =>
        {
            Inline::Always
        }
        _ if (specialized || body.calls.len() <= 1)
            && empty::loop_free(body) =>
        {
            Inline::Always
        }
        _ => Inline::Default,
    }
}
