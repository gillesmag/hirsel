use super::*;
use std::sync::OnceLock;

/// A program's individual physical rows. A slot contains only requests in the
/// program's type arena. Generic names and codecs belong to the realizing body.
#[derive(Default)]
pub(crate) struct RowRecipes(OnceLock<Box<[Slots]>>);

#[derive(Default)]
struct Slots {
    shape: OnceLock<Box<ShapeRecipe>>,
    compact: OnceLock<Box<ShapeRecipe>>,
}

#[derive(Clone, Copy)]
pub(super) enum RowKey {
    Shape(TyId),
    Compact(TyId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowRequest {
    Shape(TyId),
    Compact(TyId),
    Index(TyId, TyId),
}

impl RowRequest {
    fn in_program(self, len: usize) -> bool {
        let stable = |ty: TyId| (ty.0 as usize) < len;
        match self {
            Self::Shape(ty) | Self::Compact(ty) => stable(ty),
            Self::Index(ty, elem) => stable(ty) && stable(elem),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SigRequest {
    Callable(TyId),
    Pack(TyId),
}

impl SigRequest {
    fn in_program(self, len: usize) -> bool {
        match self {
            Self::Callable(ty) | Self::Pack(ty) => (ty.0 as usize) < len,
        }
    }
}

enum Step {
    Row(RowRequest),
    Sig(SigRequest),
    Hook(Hook, u32, Vec<TyId>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Observed {
    None,
    Row(TypeRef),
    Sig(SigRef),
}

pub(crate) struct Demand {
    step: Step,
    observed: Observed,
}

pub(super) struct ShapeRecipe {
    /// Type operands are indices of demands. Hook markers are bound by the body.
    pub(super) shape: Row,
    steps: Vec<Step>,
    pub(super) carried: Carried,
}

impl ShapeRecipe {
    pub(super) fn ready_to_share(&self) -> bool {
        self.steps.is_empty()
    }
}

impl<'p, T: TyRead> Shapes<'p, T> {
    pub(super) fn recipe_slot(&self, key: RowKey) -> Option<&'p OnceLock<Box<ShapeRecipe>>> {
        let (recipes, len) = self.recipes?;
        let (ty, compact) = match key {
            RowKey::Shape(ty) => (ty, false),
            RowKey::Compact(ty) => (ty, true),
        };
        if ty.0 as usize >= len {
            return None;
        }
        let slots = recipes
            .0
            .get_or_init(|| (0..len).map(|_| Slots::default()).collect());
        let slot = &slots[ty.0 as usize];
        Some(if compact { &slot.compact } else { &slot.shape })
    }

    pub(super) fn demand(&mut self, request: RowRequest) -> Option<TypeRef> {
        // A recipe records its direct demands. A child can prepare its own
        // recipe while the parent is reserved, including cycles back to it.
        let mut parent = self.demands.take();
        let row = match request {
            RowRequest::Shape(ty) => self.shape_row(ty),
            RowRequest::Compact(ty) => self.compact_row(ty),
            RowRequest::Index(ty, elem) => self.index_row(ty, elem),
        };
        if let (Some(demands), Some(row)) = (&mut parent, row) {
            demands.push(Demand {
                step: Step::Row(request),
                observed: Observed::Row(row),
            });
        }
        self.demands = parent;
        row
    }

    pub(super) fn demand_sig(&mut self, request: SigRequest) -> Option<SigRef> {
        let mut parent = self.demands.take();
        let sig = match request {
            SigRequest::Callable(ty) => self.build_callable_sig(ty),
            SigRequest::Pack(arg) => self.build_pack_sig(arg),
        };
        if let (Some(demands), Some(sig)) = (&mut parent, sig) {
            demands.push(Demand {
                step: Step::Sig(request),
                observed: Observed::Sig(sig),
            });
        }
        self.demands = parent;
        sig
    }

    pub(super) fn push_hook(&mut self, row: TypeRef, hook: Hook, f: u32, args: &[TyId]) {
        if let Some(demands) = &mut self.demands {
            demands.push(Demand {
                step: Step::Hook(hook, f, args.to_vec()),
                observed: Observed::None,
            });
        }
        self.hooks.push((row, hook, f, args.to_vec()));
    }

    pub(super) fn fill_from_recipe(
        &mut self,
        row: TypeRef,
        slot: Option<&OnceLock<Box<ShapeRecipe>>>,
        build: impl FnOnce(&mut Self) -> Option<TypeRef>,
    ) -> Option<TypeRef> {
        let Some(slot) = slot else {
            return build(self);
        };
        if let Some(recipe) = slot.get() {
            return self.realize_recipe(row, recipe);
        }
        let carried = self.shapes[row.index()].carried;
        self.demands = Some(Vec::new());
        let result = build(self);
        let demands = self.demands.take().expect("direct row demands");
        result?;
        if let Some(recipe) = self.prepare_recipe(row, carried, demands) {
            // Construction can recurse through other rows. Publish only once
            // the immutable shape has no local operands.
            let _ = slot.set(Box::new(recipe));
        }
        Some(row)
    }

    fn prepare_recipe(
        &self,
        row: TypeRef,
        carried: Carried,
        demands: Vec<Demand>,
    ) -> Option<ShapeRecipe> {
        if matches!(carried, Carried::Value(Ty::Ptr(_))) {
            return None;
        }
        let (_, len) = self.recipes?;
        for (i, demand) in demands.iter().enumerate() {
            match &demand.step {
                Step::Row(request) => {
                    if !request.in_program(len)
                        || demands[..i].iter().any(|d| {
                            d.observed == demand.observed
                                && matches!(d.step, Step::Row(other) if other != *request)
                        })
                    {
                        return None;
                    }
                }
                Step::Sig(request) => {
                    if !request.in_program(len)
                        || demands[..i].iter().any(|d| {
                            d.observed == demand.observed
                                && matches!(d.step, Step::Sig(other) if other != *request)
                        })
                    {
                        return None;
                    }
                }
                Step::Hook(_, _, args) if args.iter().any(|ty| ty.0 as usize >= len) => {
                    return None;
                }
                Step::Hook(..) => {}
            }
        }
        let shape = &self.shapes[row.index()];
        let shape = if shape.numbered() {
            struct Encode<'a> {
                demands: &'a [Demand],
                complete: bool,
            }
            impl RefMap for Encode<'_> {
                fn ty(&mut self, row: TypeRef) -> TypeRef {
                    let found = self
                        .demands
                        .iter()
                        .position(|d| d.observed == Observed::Row(row));
                    self.complete &= found.is_some();
                    TypeRef(found.unwrap_or_default() as u32)
                }
                fn sig(&mut self, sig: SigRef) -> SigRef {
                    let found = self
                        .demands
                        .iter()
                        .position(|d| d.observed == Observed::Sig(sig));
                    self.complete &= found.is_some();
                    SigRef(found.unwrap_or_default() as u32)
                }
                fn pointee(&mut self, _: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
                    self.complete = false;
                    hirsel_core_layout::PtRef(0)
                }
            }
            let mut shape = Shape::clone(shape);
            let mut encode = Encode {
                demands: &demands,
                complete: true,
            };
            shape.map_refs(&mut encode);
            if !encode.complete {
                return None;
            }
            Row::new(shape)
        } else {
            Row::clone(shape)
        };
        let steps = demands.into_iter().map(|d| d.step).collect();
        Some(ShapeRecipe {
            shape,
            steps,
            carried,
        })
    }

    fn realize_recipe(&mut self, row: TypeRef, recipe: &ShapeRecipe) -> Option<TypeRef> {
        let mut operands = Vec::with_capacity(recipe.steps.len());
        for demand in &recipe.steps {
            let operand = match demand {
                Step::Row(request) => Observed::Row(self.demand(*request)?),
                Step::Sig(request) => Observed::Sig(self.demand_sig(*request)?),
                Step::Hook(hook, f, args) => {
                    self.push_hook(row, *hook, *f, args);
                    if *hook == Hook::Clone {
                        Row::make_mut(&mut self.shapes[row.index()]).clone =
                            Some(FuncRef(u32::MAX));
                    }
                    Observed::None
                }
            };
            operands.push(operand);
        }
        if recipe.shape.numbered() {
            struct Decode<'a>(&'a [Observed]);
            impl RefMap for Decode<'_> {
                fn ty(&mut self, r: TypeRef) -> TypeRef {
                    match self.0[r.index()] {
                        Observed::Row(id) => id,
                        _ => panic!("recipe row operand"),
                    }
                }
                fn sig(&mut self, s: SigRef) -> SigRef {
                    match self.0[s.0 as usize] {
                        Observed::Sig(id) => id,
                        _ => panic!("recipe sig operand"),
                    }
                }
                fn pointee(&mut self, _: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
                    unreachable!("pointee recipes are not cached")
                }
            }
            let mut shape = Shape::clone(&recipe.shape);
            shape.map_refs(&mut Decode(&operands));
            self.shapes[row.index()] = Row::new(shape);
        } else {
            self.shapes[row.index()] = Row::clone(&recipe.shape);
        }
        word_carriage(self.shapes, row.index());
        Some(row)
    }
}
