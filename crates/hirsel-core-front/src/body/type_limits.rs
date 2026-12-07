use super::*;
use crate::type_limits::{
    Expansion, ExpansionScratch, Extent, LAYOUT_BYTES, TYPE_DEPTH, TYPE_NODES, TooDeep,
    structural_extent,
};
use hirsel_core_layout::LayoutError;

#[derive(Default)]
pub(super) struct TypeLimitsScratch {
    inline: ExpansionScratch,
    structural: HashMap<TyId, Extent>,
    admitted: HashSet<TyId>,
    columns: crate::columns_check::Types,
}

pub(super) struct TypeLimits<'a> {
    inline: Expansion<'a>,
    structural: HashMap<TyId, Extent>,
    admitted: HashSet<TyId>,
    columns: crate::columns_check::Types,
}

impl<'a> TypeLimits<'a> {
    pub(super) fn with_scratch(p: &'a Program<'_>, scratch: TypeLimitsScratch) -> Self {
        Self {
            inline: Expansion::for_body_with_scratch(&p.decls, scratch.inline),
            structural: scratch.structural,
            admitted: scratch.admitted,
            columns: scratch.columns,
        }
    }

    pub(super) fn into_scratch(mut self) -> TypeLimitsScratch {
        self.structural.clear();
        self.admitted.clear();
        self.columns.clear_keep_capacity();
        TypeLimitsScratch {
            inline: self.inline.into_scratch(),
            structural: self.structural,
            admitted: self.admitted,
            columns: self.columns,
        }
    }
}

impl Cx<'_, '_, '_> {
    /// How a value of `ty` is carried in this body.
    #[inline(always)]
    pub(super) fn rep(&mut self, ty: TyId) -> Result<Rep, &'static str> {
        if let Some(scalar) = scalar_kind(ty) {
            return Ok(Rep::Scalar(Ty::Scalar(scalar)));
        }
        if ty == UNIT || ty == NEVER {
            return Ok(Rep::None);
        }
        if let Some(&rep) = self.reps.get(&ty) {
            return rep;
        }
        self.rep_slow(ty)
    }

    #[cold]
    #[inline(never)]
    fn rep_slow(&mut self, ty: TyId) -> Result<Rep, &'static str> {
        if !self.admit_type(ty, self.node) {
            return Err("the type exceeds the checker's resource limits");
        }
        self.e.layout_error = None;
        let rep = self.e.rep(self.p, &mut self.t, ty);
        let rep = match self.e.layout_error.take() {
            Some(LayoutError::LogicalRange { bytes, .. }) => {
                self.refuse(
                    "OWN-2",
                    self.node,
                    format!(
                        "the body type needs {bytes} bytes of logical storage, past the limit of \
                         {} bytes",
                        u64::MAX
                    ),
                );
                Err("the type exceeds the logical size limit")
            }
            Some(LayoutError::NativeRange { bytes, .. }) => {
                self.refuse_type_layout(self.node, bytes);
                return Err("the type exceeds the checker's resource limits");
            }
            _ => rep,
        };
        if let Ok(rep) = rep
            && !self.admit_type_layout(ty, rep)
        {
            return Err("the type exceeds the checker's resource limits");
        }
        self.reps.insert(ty, rep);
        rep
    }

    pub(super) fn refuse_type_resource(
        &mut self,
        n: NodeId,
        message: String,
        budget: crate::ResourceBudget,
    ) {
        self.out
            .resource_refusal
            .get_or_insert_with(|| crate::ResourceRefusal {
                site: self.p.site(self.at, n),
                message,
                budget,
            });
        self.halt();
    }

    pub(super) fn instance_row(
        &mut self,
        f: usize,
        types: &[TyId],
        n: NodeId,
    ) -> Result<(FuncId, SigId), &'static str> {
        use std::hash::BuildHasher;
        if types.is_empty() {
            return self.e.row(self.p, &mut self.t, f);
        }
        let callee = &self.p.fns[f];
        for &arg in types {
            if !self.admit_type(arg, n) {
                return Err("instance type was refused");
            }
        }
        if callee.body.is_some() {
            let mut arguments = Vec::new();
            for (i, &ty) in types.iter().enumerate() {
                let shared = self.closed_type_facts.get(ty.0 as usize);
                if let Some(facts) = shared
                    && facts
                        .columns_none
                        .load(std::sync::atomic::Ordering::Relaxed)
                        == 1
                {
                    continue;
                }
                match self
                    .type_limits
                    .columns
                    .argument(&self.p.decls, &mut self.t, ty)
                {
                    Some(arg) => arguments.push((i as u32, arg)),
                    None => {
                        if let Some(facts) = shared
                            && !has_param(&self.p.types, ty)
                        {
                            facts
                                .columns_none
                                .store(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            }
            if !arguments.is_empty() {
                self.out.columns.calls.push(crate::ColumnsCall {
                    callee: callee.path.clone(),
                    site: self.p.site(self.at, n),
                    arguments,
                });
            }
        }
        let hash = rustc_hash::FxBuildHasher.hash_one((f, types));
        if let Some(instance) = self.instance_rows.find(hash, |instance| {
            instance.definition == f && instance.arguments.get(&self.instance_args) == Some(types)
        }) {
            return Ok(instance.row);
        }
        for ty in callee.params.iter().map(|p| p.ty).chain([callee.result]) {
            let ty = subst(&mut self.t, ty, types);
            if !self.admit_type(ty, n) {
                return Err("instance signature was refused");
            }
        }
        let row = self.e.instance(self.p, &mut self.t, f, types)?;
        let arguments = PoolRange::push(&mut self.instance_args, types.iter().copied());
        self.instance_rows.insert_unique(
            hash,
            BodyInstance {
                definition: f,
                arguments,
                hash,
                row,
            },
            |instance| instance.hash,
        );
        Ok(row)
    }

    /// Admit a type before a query walks its expanded tree or renders its name.
    #[inline(always)]
    pub(super) fn admit_type(&mut self, ty: TyId, n: NodeId) -> bool {
        if ty <= HOLE {
            return true;
        }
        let shared = self.closed_type_facts.get(ty.0 as usize);
        if let Some(facts) = shared
            && facts.admitted.load(std::sync::atomic::Ordering::Relaxed) == 1
            && self.out.resource_refusal.is_none()
        {
            return true;
        }
        if self.type_limits.admitted.contains(&ty) {
            return true;
        }
        self.admit_type_slow(ty, n)
    }

    #[cold]
    #[inline(never)]
    fn admit_type_slow(&mut self, ty: TyId, n: NodeId) -> bool {
        let shared = self.closed_type_facts.get(ty.0 as usize);
        if self.out.resource_refusal.is_some() {
            return false;
        }
        let structural = structural_extent(&self.t, &mut self.type_limits.structural, ty, 1);
        let extent = structural.and_then(|shape| {
            if shape.nodes > TYPE_NODES || shape.depth > TYPE_DEPTH {
                return Ok(shape);
            }
            let inline = self.type_limits.inline.extent(&mut self.t, ty)?;
            Ok(Extent {
                nodes: shape.nodes.max(inline.nodes),
                depth: shape.depth.max(inline.depth),
            })
        });
        let (message, budget) = match extent {
            Ok(e) if e.nodes > TYPE_NODES => (
                format!(
                    "the body type expands to at least {} type nodes, past the checker's limit of \
                 {TYPE_NODES} nodes in one type",
                    e.nodes
                ),
                crate::ResourceBudget::new(e.nodes as u128, TYPE_NODES as u64, "type nodes"),
            ),
            Ok(e) if e.depth > TYPE_DEPTH => (
                format!(
                    "the body type nests types {} deep, past the checker's limit of \
                 {TYPE_DEPTH} levels in one type",
                    e.depth
                ),
                crate::ResourceBudget::new(e.depth as u128, TYPE_DEPTH as u64, "type levels"),
            ),
            Err(TooDeep) => (
                format!(
                    "the body type nests types more than {TYPE_DEPTH} deep, \
                 the checker's limit of levels in one type"
                ),
                crate::ResourceBudget::new(
                    TYPE_DEPTH as u128 + 1,
                    TYPE_DEPTH as u64,
                    "type levels",
                ),
            ),
            Ok(_) => {
                if let Err(message) = self.type_limits.columns.check(
                    &self.p.decls,
                    &mut self.t,
                    ty,
                    &mut self.out.columns.parameters,
                ) {
                    self.refuse("FAIL-8", n, message);
                    return false;
                }
                self.type_limits.admitted.insert(ty);
                if let Some(facts) = shared
                    && !has_param(&self.p.types, ty)
                {
                    facts
                        .admitted
                        .store(1, std::sync::atomic::Ordering::Relaxed);
                }
                return true;
            }
        };
        self.refuse_type_resource(n, message, budget);
        false
    }

    pub(super) fn admit_type_layout(&mut self, ty: TyId, rep: Rep) -> bool {
        if let Rep::Place(id) = rep
            && !has_param(&self.t, ty)
            && let size = self.e.size(id)
            && size > LAYOUT_BYTES
        {
            self.refuse_type_layout(self.node, size.into());
            return false;
        }
        true
    }
    fn refuse_type_layout(&mut self, n: NodeId, size: u128) {
        self.refuse_type_resource(
            n,
            format!(
                "the body type is {size} bytes, past the checker's limit of \
                 {LAYOUT_BYTES} bytes for one type (FAIL-17)"
            ),
            crate::ResourceBudget::new(size, LAYOUT_BYTES, "bytes"),
        );
    }

    pub(super) fn check_type(&mut self, ty: TyId, n: NodeId) -> TyId {
        if self.admit_type(ty, n) { ty } else { ERROR }
    }
}
