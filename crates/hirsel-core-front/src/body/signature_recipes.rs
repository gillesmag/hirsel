use super::*;
use std::sync::OnceLock;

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

use crate::layout::CarriedShape;

#[derive(Clone, Copy)]
enum RowDemand {
    Fixed(TyId),
    Row(TyId),
    Ptr(TyId, Mode),
    MutPtr(TyId),
    Region,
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
            Self::Ptr(..) | Self::MutPtr(_) | Self::Region => {
                unreachable!("pointer demand binds to Ty")
            }
        }
    }
    fn bind_ptr(
        self,
        e: &mut Emitter,
        p: &Program,
        t: &mut impl TyRead,
    ) -> Result<Ty, &'static str> {
        let (Self::Ptr(ty, _) | Self::MutPtr(ty)) = self else {
            unreachable!("row demand binds to TypeId")
        };
        let Carried::Value(v) = e.carried_of(p, t, ty).ok_or(UNBUILT)? else {
            return Err(UNBUILT);
        };
        Ok(v)
    }
}

const UNBUILT: &str = "values of this type are not built";

fn collect_generic_keys(t: &impl TyRead, ty: TyId, witnessed: &[TyId], out: &mut Vec<(bool, u32)>) {
    match t.kind(ty).clone() {
        TyKind::Param(p) => out.push((false, p)),
        TyKind::Region(Root::Generic(g)) => {
            if !witnessed.contains(&ty) {
                out.push((true, g));
            }
        }
        TyKind::Anchored(x, root) => {
            collect_generic_keys(t, x, witnessed, out);
            collect_generic_keys(t, root, witnessed, out);
        }
        TyKind::View(x) | TyKind::Array(x, _) => {
            collect_generic_keys(t, x, witnessed, out);
        }
        TyKind::Adt(_, args) | TyKind::Tuple(args) => {
            for a in args {
                collect_generic_keys(t, a, witnessed, out);
            }
        }
        TyKind::Fn(params, result, ..) => {
            for (_, p) in params {
                collect_generic_keys(t, p, witnessed, out);
            }
            collect_generic_keys(t, result, witnessed, out);
        }
        _ => {}
    }
}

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
            let published = match *t.kind(fd.callable) {
                TyKind::Fn(_, result, ..) => result,
                _ => fd.result,
            };
            let anchored_result = subst(t, published, arguments);
            let mut source_params = Vec::with_capacity(fd.params.len());
            let mut addr_params = Vec::new();
            let mut region_params = Vec::new();
            for (i, q) in fd.params.iter().enumerate() {
                let ty = subst(t, q.ty, arguments);
                let (shape, carried) = carriage(p, t, ty)?;
                let (param, demand, convert) = match (q.mode, carried) {
                    (Mode::Mut, CarriedShape::Scalar(s)) => (
                        Param::Address {
                            place: PlaceTy::Value(Ty::Scalar(s)),
                            loan: Loan::Mut,
                        },
                        None,
                        false,
                    ),
                    (Mode::Mut, CarriedShape::Vector(v)) => (
                        Param::Address {
                            place: PlaceTy::Value(Ty::Vector(v)),
                            loan: Loan::Mut,
                        },
                        None,
                        false,
                    ),
                    (Mode::Mut, CarriedShape::Pointer) if matches!(t.kind(shape), TyKind::Adt(d, _) if p.decls[d.index()].role == Some(Role::Writer)) => {
                        (
                            Param::Value(Ty::Scalar(Scalar::U64)),
                            Some(RowDemand::Ptr(shape, Mode::Mut)),
                            false,
                        )
                    }
                    (Mode::Mut, CarriedShape::Pointer) => (
                        Param::Address {
                            place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                            loan: Loan::Mut,
                        },
                        Some(RowDemand::MutPtr(shape)),
                        false,
                    ),
                    (Mode::Mut, CarriedShape::Nothing) => {
                        (address(Loan::Mut), Some(RowDemand::Row(ty)), false)
                    }
                    (mode, CarriedShape::Address) => (
                        address(loan(mode)),
                        Some(RowDemand::Fixed(shape)),
                        mode != Mode::Mut,
                    ),
                    (_, CarriedShape::Scalar(s)) => (Param::Value(Ty::Scalar(s)), None, false),
                    (_, CarriedShape::Vector(v)) => (Param::Value(Ty::Vector(v)), None, false),
                    (mode, CarriedShape::Pointer) => (
                        Param::Value(Ty::Scalar(Scalar::U64)),
                        Some(RowDemand::Ptr(shape, mode)),
                        false,
                    ),
                    (_, CarriedShape::Nothing) => continue,
                };
                let physical = signature.params.len() as u32;
                if matches!(t.kind(q.ty), TyKind::Adt(d, _) if p.decls[d.index()].role == Some(Role::Region))
                {
                    region_params.push((t.mk(TyKind::Region(Root::Parameter(i as u32))), physical));
                } else if matches!(param, Param::Address { .. })
                    || matches!(demand, Some(RowDemand::Ptr(..)))
                {
                    source_params.push((
                        q.ty,
                        physical,
                        matches!(
                            param,
                            Param::Address {
                                loan: Loan::Mut,
                                ..
                            }
                        ),
                    ));
                }
                if let Param::Address { loan, .. } = param {
                    addr_params.push((q.ty, physical, loan));
                }
                if fd.anchors.contains(&(i as u32)) {
                    let k = signature.params.len() as u32;
                    let from = if matches!(t.kind(ty), TyKind::Adt(d, _) if p.decls[d.index()].role == Some(Role::Region))
                        && matches!(demand, Some(RowDemand::Ptr(..) | RowDemand::MutPtr(_)))
                    {
                        Some(hirsel_core_ir::KeptFrom::Region(k))
                    } else if matches!(param, Param::Address { .. }) {
                        Some(hirsel_core_ir::KeptFrom::Place(k))
                    } else {
                        None
                    };
                    if let Some(from) = from {
                        let paths = if matches!(from, hirsel_core_ir::KeptFrom::Region(_)) {
                            crate::types::region_result_fields(t, anchored_result, i as u32)
                        } else {
                            vec![Vec::new()]
                        };
                        for fields in paths {
                            anchors.push(Kept {
                                into: Held::Result,
                                from,
                                fields,
                            });
                        }
                    }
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
                CarriedShape::Address => {
                    result = Some(RowDemand::Fixed(shape));
                }
                CarriedShape::Scalar(s) => signature.results.push(Result_::Value(Ty::Scalar(s))),
                CarriedShape::Vector(v) => signature.results.push(Result_::Value(Ty::Vector(v))),
                CarriedShape::Pointer => {
                    result = Some(RowDemand::Ptr(shape, Mode::Take));
                }
                CarriedShape::Nothing => {}
            }
            if !matches!(result, Some(RowDemand::Fixed(_))) {
                anchors.clear();
            }
            let generic_witnesses = super::region_abi::generic_regions(&p.decls, t, fd);
            if !addr_params.is_empty() {
                let mut dst_keys = Vec::new();
                let mut src_keys = Vec::new();
                if matches!(result, Some(RowDemand::Fixed(_))) {
                    collect_generic_keys(t, published, &generic_witnesses, &mut dst_keys);
                    if !dst_keys.is_empty() {
                        for &(pty, physical, _) in &addr_params {
                            src_keys.clear();
                            collect_generic_keys(t, pty, &generic_witnesses, &mut src_keys);
                            if src_keys.iter().any(|k| dst_keys.contains(k)) {
                                anchors.push(Kept {
                                    into: Held::Result,
                                    from: hirsel_core_ir::KeptFrom::RegionOf(physical),
                                    fields: vec![],
                                });
                            }
                        }
                    }
                }
                for &(dst_ty, dst_phys, dst_loan) in &addr_params {
                    if dst_loan != Loan::Mut {
                        continue;
                    }
                    dst_keys.clear();
                    collect_generic_keys(t, dst_ty, &generic_witnesses, &mut dst_keys);
                    if dst_keys.is_empty() {
                        continue;
                    }
                    for &(src_ty, src_phys, _) in &addr_params {
                        if src_phys == dst_phys {
                            continue;
                        }
                        src_keys.clear();
                        collect_generic_keys(t, src_ty, &generic_witnesses, &mut src_keys);
                        if src_keys.iter().any(|k| dst_keys.contains(k)) {
                            anchors.push(Kept {
                                into: Held::Param(dst_phys),
                                from: hirsel_core_ir::KeptFrom::RegionOf(src_phys),
                                fields: vec![],
                            });
                        }
                    }
                }
            }
            for root in generic_witnesses {
                let j = signature.params.len();
                params.push((j, RowDemand::Region));
                signature.params.push(Param::Value(Ty::Scalar(Scalar::U64)));
                abi.params.push(false);
                region_params.push((root, j as u32));
                if matches!(result, Some(RowDemand::Fixed(_))) {
                    for fields in super::region_abi::fields(t, published, root) {
                        anchors.push(Kept {
                            into: Held::Result,
                            from: hirsel_core_ir::KeptFrom::Region(j as u32),
                            fields,
                        });
                    }
                }
            }
            for (root, physical) in region_params {
                super::region_abi::bind_inputs(t, &source_params, root, physical, &mut anchors);
            }
            anchors.sort_unstable();
            anchors.dedup();
            signature.anchors = std::mem::take(&mut anchors);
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
            match demand {
                RowDemand::Region => {
                    let pt = e.pt(Pointee::Token(IrTokenKind::Region));
                    signature.params[i] = Param::Borrow {
                        pt,
                        loan: Loan::View,
                    };
                }
                RowDemand::Ptr(_, mode) => {
                    let ty = demand.bind_ptr(e, p, t)?;
                    signature.params[i] = callable_abi::carried_param(mode, ty, &e.module.pointees);
                }
                RowDemand::MutPtr(_) => {
                    let ty = demand.bind_ptr(e, p, t)?;
                    signature.params[i] = Param::Address {
                        place: PlaceTy::Value(ty),
                        loan: Loan::Mut,
                    };
                }
                RowDemand::Fixed(_) | RowDemand::Row(_) => {
                    let row = demand.bind(e, p, t)?;
                    let Param::Address { place, .. } = &mut signature.params[i] else {
                        unreachable!("only a signature address has a row operand");
                    };
                    *place = PlaceTy::Declared(row);
                }
            }
        }
        if self.refused {
            return Err(UNBUILT);
        }
        if let Some(demand) = self.result {
            match demand {
                RowDemand::Ptr(..) => signature
                    .results
                    .push(Result_::carried(demand.bind_ptr(e, p, t)?)),
                _ => signature.dest = Some(demand.bind(e, p, t)?),
            }
        }
        Ok((signature, abi))
    }
}

fn carriage(p: &Program, t: &impl TyRead, mut ty: TyId) -> Option<(TyId, CarriedShape)> {
    while let TyKind::Anchored(inner, _) | TyKind::View(inner) = *t.kind(ty) {
        ty = inner;
    }
    Some((ty, crate::layout::carried_shape(&p.decls, t, ty)?))
}

fn address(loan: Loan) -> Param {
    Param::Address {
        place: PlaceTy::Declared(TypeId(0)),
        loan,
    }
}

impl Emitter {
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
            let target_ty = if arguments.is_empty() {
                fd.params[0].ty
            } else {
                subst(t, fd.params[0].ty, arguments)
            };
            let row = self.type_row(p, t, target_ty).ok_or(UNBUILT)?;
            return Ok((
                finalizer_signature(self, row),
                scalar_abi::SignatureAbi::default(),
            ));
        }
        if fd.clone_of.is_some() {
            let target_ty = if arguments.is_empty() {
                fd.params[0].ty
            } else {
                subst(t, fd.params[0].ty, arguments)
            };
            let row = self.type_row(p, t, target_ty).ok_or(UNBUILT)?;
            return Ok((
                clone_body_signature(row),
                scalar_abi::SignatureAbi::default(),
            ));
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
