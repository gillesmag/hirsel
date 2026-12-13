//! FFI-12 import signatures: the shape of a function bound to a guest import.
use crate::{FnDecl, Mode, Program, TyKind};
use hirsel_core_layout::Scalar;
use hirsel_core_layout::abi_layout::contained_v3::Lane;

/// The lanes of a callback that crosses into Wasm: its trailing by-value
/// scalars and its result, `None` for `()`.
pub type CallbackLanes = (Vec<Lane>, Option<Lane>);

impl Program<'_> {
    /// FFI-12: `pub fn f(mut m: foreign.GuestMemory, p0: T0, ...) -> R`, named,
    /// monomorphic and capture-free, with scalar lanes and at most one result.
    /// Host state is a later surface and is refused here.
    pub fn contained_callback(&self, function: &FnDecl) -> Result<CallbackLanes, String> {
        if !function.visibility.is_public() {
            return Err(format!("{} is private", function.path));
        }
        if !function.generics.is_empty() {
            return Err(format!("{} is generic", function.path));
        }
        if function.waits {
            return Err(format!("{} is waits", function.path));
        }
        if function.body.is_none() {
            return Err(format!("{} has no body", function.path));
        }
        let memory = |index: usize| {
            function
                .params
                .get(index)
                .is_some_and(|param| self.is_guest_memory(param.ty))
        };
        let lanes = match function.params.first() {
            Some(first) if memory(0) => {
                if first.mode != Mode::Mut {
                    return Err(format!(
                        "{} takes its guest memory other than mut",
                        function.path
                    ));
                }
                &function.params[1..]
            }
            Some(_) if memory(1) => {
                return Err(format!(
                    "{} takes host state, which contained imports do not admit yet",
                    function.path
                ));
            }
            _ => {
                return Err(format!(
                    "{} does not take mut m: foreign.GuestMemory first",
                    function.path
                ));
            }
        };
        let params = lanes
            .iter()
            .map(|param| {
                let lane =
                    (self.lane(param.ty)).filter(|_| param.mode == Mode::View && !param.bytes);
                lane.ok_or_else(|| {
                    format!(
                        "{} takes {}, which is not a by-value i32, u32, i64, u64, f32 or f64",
                        function.path,
                        self.index.symbols.text(param.name),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        let result = match self.types.kind(function.result) {
            TyKind::Unit => None,
            _ => Some(self.lane(function.result).ok_or_else(|| {
                format!(
                    "{} returns other than (), i32, u32, i64, u64, f32 or f64",
                    function.path
                )
            })?),
        };
        Ok((params, result))
    }

    fn is_guest_memory(&self, ty: crate::TyId) -> bool {
        matches!(self.types.kind(ty), TyKind::Adt(d, args)
            if args.is_empty() && self.decls[d.index()].path.is_core("foreign.GuestMemory"))
    }

    fn lane(&self, ty: crate::TyId) -> Option<Lane> {
        Some(match self.types.kind(ty) {
            TyKind::Scalar(Scalar::I32) => Lane::I32,
            TyKind::Scalar(Scalar::U32) => Lane::U32,
            TyKind::Scalar(Scalar::I64) => Lane::I64,
            TyKind::Scalar(Scalar::U64) => Lane::U64,
            TyKind::Scalar(Scalar::F32) => Lane::F32,
            TyKind::Scalar(Scalar::F64) => Lane::F64,
            _ => return None,
        })
    }
}
