use super::*;
use std::sync::OnceLock;

/// Source ABI before sealing. Declaration signatures are stored once per
/// program, with type demands in source order. Every body binds its own rows.
#[derive(Default)]
pub(crate) struct SignatureRecipes(OnceLock<Box<[OnceLock<Box<SignatureRecipe>>]>>);

struct SignatureRecipe {
    signature: Signature,
    abi: scalar_abi::SignatureAbi,
    rows: SignatureRows,
}

struct SignatureRows {
    params: Vec<(usize, RowDemand)>,
    result: Option<RowDemand>,
    refused: bool,
}

#[derive(Clone, Copy)]
enum RowDemand {
    Fixed(TyId),
    Row(TyId),
}

impl RowDemand {
    fn bind(
        self,
        e: &mut Emitter,
        p: &Program,
        t: &mut impl TyRead,
    ) -> Result<TypeId, &'static str> {
        match self {
            Self::Fixed(ty) => e.fixed_row(p, t, ty),
            Self::Row(ty) => e.type_row(p, t, ty).ok_or(UNBUILT),
        }
    }
}

const UNBUILT: &str = "values of this type are not built";

impl SignatureRecipe {
    fn prepare(
        p: &Program,
        t: &mut impl TyRead,
        fd: &crate::decls::FnDecl,
        arguments: &[TyId],
    ) -> Self {
        let mut signature = Signature::new(Vec::new(), Vec::new(), None);
        let mut abi = scalar_abi::SignatureAbi {
            params: Vec::new(),
            result: true,
            indirect: false,
        };
        let mut params = Vec::new();
        let mut anchors = Vec::new();
        let mut result = None;
        let mut prepare = || {
            for (i, q) in fd.params.iter().enumerate() {
                let ty = subst(t, q.ty, arguments);
                let (shape, carried) = carriage(p, t, ty)?;
                let (param, demand, convert) = match (q.mode, carried) {
                    (Mode::Mut, Carried::Value(value)) => (
                        Param::Address {
                            place: PlaceTy::Value(value),
                            loan: Loan::Mut,
                        },
                        None,
                        false,
                    ),
                    (Mode::Mut, Carried::Nothing) => {
                        (address(Loan::Mut), Some(RowDemand::Row(ty)), false)
                    }
                    (mode, Carried::Address) => (
                        address(loan(mode)),
                        Some(RowDemand::Fixed(shape)),
                        mode != Mode::Mut,
                    ),
                    (_, Carried::Value(value)) => (Param::Value(value), None, false),
                    (_, Carried::Nothing) => continue,
                };
                if matches!(param, Param::Address { .. }) && fd.anchors.contains(&(i as u32)) {
                    anchors.push(signature.params.len() as u32);
                }
                if let Some(demand) = demand {
                    params.push((signature.params.len(), demand));
                }
                signature.params.push(param);
                abi.params.push(convert);
            }
            let ty = subst(t, fd.result, arguments);
            signature.never = matches!(t.kind(ty), TyKind::Never);
            let (shape, carried) = carriage(p, t, ty)?;
            match carried {
                Carried::Address => {
                    result = Some(RowDemand::Fixed(shape));
                    signature.anchors = std::mem::take(&mut anchors);
                }
                Carried::Value(value) => signature.results.push(value),
                Carried::Nothing => {}
            }
            Some(())
        };
        let refused = prepare().is_none();
        Self {
            signature,
            abi,
            rows: SignatureRows {
                params,
                result,
                refused,
            },
        }
    }
}

impl SignatureRows {
    fn realize(
        &self,
        e: &mut Emitter,
        p: &Program,
        t: &mut impl TyRead,
        mut signature: Signature,
        abi: scalar_abi::SignatureAbi,
    ) -> Result<(Signature, scalar_abi::SignatureAbi), &'static str> {
        for &(i, demand) in &self.params {
            let row = demand.bind(e, p, t)?;
            let Param::Address { place, .. } = &mut signature.params[i] else {
                unreachable!("only a signature address has a row operand");
            };
            *place = PlaceTy::Declared(row);
        }
        // A later refusal must still demand the earlier parameter layouts.
        if self.refused {
            return Err(UNBUILT);
        }
        if let Some(demand) = self.result {
            signature.dest = Some(demand.bind(e, p, t)?);
        }
        Ok((signature, abi))
    }
}

/// The type whose row supplies a place and its source carriage.
fn carriage(p: &Program, t: &impl TyRead, mut ty: TyId) -> Option<(TyId, Carried)> {
    while let TyKind::Anchored(inner, _) | TyKind::View(inner) = *t.kind(ty) {
        ty = inner;
    }
    Some((ty, crate::layout::carried(&p.decls, t, ty)?))
}

fn address(loan: Loan) -> Param {
    Param::Address {
        place: PlaceTy::Declared(TypeId(0)),
        loan,
    }
}

impl Emitter {
    /// The CoreIR signature of the program's function `f`, or the gap that
    /// keeps it from having one.
    pub fn signature(&mut self, p: &Program, f: usize) -> Result<Signature, &'static str> {
        let mut t = Local::with_program(p);
        self.signature_inst(p, &mut t, f, &[]).map(|(sig, _)| sig)
    }

    pub(super) fn signature_inst(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        f: usize,
        arguments: &[TyId],
    ) -> Result<(Signature, scalar_abi::SignatureAbi), &'static str> {
        crate::cost_scope!("phase", "layout/drop recipes");
        let fd = &p.fns[f];
        if fd.drop_of.is_some() {
            return Ok((finalizer_signature(), scalar_abi::SignatureAbi::default()));
        }
        if fd.clone_of.is_some() {
            return Ok((clone_body_signature(), scalar_abi::SignatureAbi::default()));
        }
        if arguments.is_empty() {
            let slots = p
                .signature_rows
                .0
                .get_or_init(|| (0..p.fns.len()).map(|_| OnceLock::new()).collect());
            let recipe =
                slots[f].get_or_init(|| Box::new(SignatureRecipe::prepare(p, t, fd, arguments)));
            return recipe
                .rows
                .realize(self, p, t, recipe.signature.clone(), recipe.abi.clone());
        }
        let SignatureRecipe {
            signature,
            abi,
            rows,
        } = SignatureRecipe::prepare(p, t, fd, arguments);
        rows.realize(self, p, t, signature, abi)
    }
}
