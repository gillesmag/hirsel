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
                            .any(|p| matches!(p, Param::Own(_) | Param::Borrow { .. }))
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

/// The most Core instructions of an always-inline body that a partitioned
/// release unit still inlines. The bounded partition release pipeline runs the
/// full function-level release passes without the cost-based CGSCC inliner and
/// keeps other call boundaries within its memory budget; a larger always-inline
/// body stays out of line there.
#[cfg(hirsel_lazy_core)]
pub(super) const PARTITION_ALWAYS_LIMIT: usize = 96;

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
        "std@1/codec/need"
        | "std@1/codec/put_byte"
        | "std@1/codec/put_unit"
        | "std@1/codec/put_bool"
        | "std@1/codec/put_u8"
        | "std@1/codec/put_u16"
        | "std@1/codec/put_u32"
        | "std@1/codec/put_u64"
        | "std@1/codec/put_i8"
        | "std@1/codec/put_i16"
        | "std@1/codec/put_i32"
        | "std@1/codec/put_i64"
        | "std@1/codec/take_unit"
        | "std@1/codec/take_bool"
        | "std@1/codec/take_u8"
        | "std@1/codec/take_u16"
        | "std@1/codec/take_u32"
        | "std@1/codec/take_u64"
        | "std@1/codec/take_i8"
        | "std@1/codec/take_i16"
        | "std@1/codec/take_i32"
        | "std@1/codec/take_i64"
        | "std@1/codec/take_tag"
        | "std@1/codec/emit_with"
        | "std@1/codec/take_with"
        | "std@1/codec/take_payload"
        | "std@1/codec/encode_octets" => Inline::Always,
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
            && matches!(
                sig.results.as_slice(),
                [hirsel_core_ir::Result_::Value(Ty::Scalar(
                    Scalar::Bool
                        | Scalar::U8
                        | Scalar::I8
                        | Scalar::U16
                        | Scalar::I16
                        | Scalar::U32
                        | Scalar::I32
                        | Scalar::U64
                        | Scalar::I64
                ))]
            )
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
