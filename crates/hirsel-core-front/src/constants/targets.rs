//! Toolchain constants and constants that depend on them (LANG-20, PROG-6): each is
//! evaluated once per target core module `target` names, and a failure on any one
//! refuses it on all.
use super::*;
use hirsel_core_layout::BuildTarget as Target;
use hirsel_core_syntax::Tree;

/// A constant item's last child and whether it is an initialiser: a constant without
/// one ends at its type, after any attribute and visibility marker.
pub(super) fn initialiser(tree: &Tree, kids: &[NodeId]) -> (NodeId, bool) {
    let last = *kids.last().unwrap();
    let before = kids.len().checked_sub(2).map(|i| tree.node(kids[i]).kind);
    let marker = matches!(
        before,
        None | Some(
            NodeKind::Attribute | NodeKind::Public | NodeKind::PackageVisibility | NodeKind::Opaque
        )
    );
    (last, !marker)
}

impl Program<'_> {
    /// The values of a constant without an initialiser: only `target.os: Os` and
    /// `target.arch: Arch` in core module `target`, which the toolchain supplies.
    pub(super) fn toolchain(
        &mut self,
        at: ItemRef,
        ty: TyId,
    ) -> Option<[ConstValue; Target::ALL.len()]> {
        let item = self.item(at);
        let name = self
            .index
            .symbols
            .text(item.symbol(item.tree.node(item.root).token.unwrap()));
        let module = self.index.module_path(self.modules[at.module as usize].id);
        let in_target = module.package.name == "core" && module.modules == ["target"];
        let ty_name = match (name, in_target) {
            ("os", true) => "Os",
            ("arch", true) => "Arch",
            _ => {
                self.const_refuse(
                    at,
                    item.root,
                    "a constant needs an initialiser; only the toolchain supplies \
                     `target.os` and `target.arch`",
                );
                return None;
            }
        };
        let TyKind::Adt(d, _) = *self.types.kind(ty) else {
            return None;
        };
        let decl = &self.decls[d.index()];
        let DeclBody::Variant(cases) = &decl.body else {
            return None;
        };
        if decl.path.0.name != ty_name {
            return None;
        }
        let start = self.constant_parts.len() as u32;
        let mut values = [None; Target::ALL.len()];
        for target in Target::ALL {
            let case = if name == "os" {
                target.source_os()
            } else {
                target.source_arch()
            };
            let case = cases.iter().position(|c| c.name == case)? as u32;
            values[target.index()] = Some(ConstValue {
                ty,
                data: ConstData::Fields {
                    start,
                    len: 0,
                    case: Some(case),
                },
            });
        }
        Some(values.map(Option::unwrap))
    }

    /// Evaluate constant `i`. One that reads a target-dependent constant is evaluated
    /// for every target, and its refusals name the target they fail on.
    pub(super) fn evaluate_constant(&mut self, i: usize, string: Option<TyId>) {
        let c = &self.constants[i];
        let (at, expr, ty) = (c.at, c.expr, c.ty);
        if ty == ERROR {
            return;
        }
        let (refusals, parts) = (self.refusals.len(), self.constant_parts.len());
        let mut constructor_types = BTreeSet::new();
        let (value, targeted) =
            self.evaluate_at(at, expr, ty, string, None, &mut constructor_types);
        if !targeted {
            self.constants[i].value = value;
            self.constants[i].constructor_types = constructor_types;
            return;
        }
        self.refusals.truncate(refusals);
        self.constant_parts.truncate(parts);
        constructor_types.clear();
        let mut values = [None; Target::ALL.len()];
        for target in Target::ALL {
            let mark = self.refusals.len();
            values[target.index()] = self
                .evaluate_at(
                    at,
                    expr,
                    ty,
                    string,
                    Some(target.index()),
                    &mut constructor_types,
                )
                .0;
            for r in &mut self.refusals[mark..] {
                r.message = format!("{}, for target {}", r.message, target.triple());
            }
            if values[target.index()].is_none() {
                return;
            }
        }
        self.constants[i].targets = Some(values.map(Option::unwrap));
        self.constants[i].constructor_types = constructor_types;
    }

    fn evaluate_at(
        &mut self,
        at: ItemRef,
        expr: NodeId,
        ty: TyId,
        string: Option<TyId>,
        target: Option<usize>,
        constructor_types: &mut BTreeSet<DefPath>,
    ) -> (Option<ConstValue>, bool) {
        let mut cx = ConstCx {
            p: self,
            at,
            ascribing: false,
            target,
            targeted: false,
            early: false,
            constructor_types: Some(constructor_types),
        };
        let value = if Some(ty) == string {
            cx.static_string(expr, ty)
        } else {
            cx.expr(expr, Some(ty), true)
        };
        (value, cx.targeted)
    }
}

impl ConstCx<'_, '_> {
    /// Constant `id`'s value at this evaluation's target.
    pub(super) fn read(&mut self, id: u32) -> Option<ConstValue> {
        let c = &self.p.constants[id as usize];
        match (c.targets, self.target) {
            (Some(values), Some(t)) => Some(values[t]),
            (Some(_), None) => {
                self.targeted = true;
                None
            }
            (None, _) => c.value,
        }
    }
}

impl Program<'_> {
    /// Decide which `match` scrutinees and `if` conditions are constant expressions
    /// (PROG-6): exactly what a constant's initialiser admits, so no call and no local.
    /// Deciding refuses nothing; a branch that does not evaluate keeps every arm.
    pub(crate) fn prepare_constant_branches(&mut self, all: bool) {
        self.branch_base = Some(crate::layer::BranchBase {
            types: self.types.len(),
            parts: self.constant_parts.len() - self.constant_parts.base_len(),
            strings: self.constant_strings.len() - self.constant_strings.base_len(),
        });
        if all {
            for m in self.library_modules..self.modules.len() {
                for i in 0..self.modules[m].syntax.items().len() {
                    self.decide_item_branches(ItemRef {
                        module: m as u32,
                        item: i as u32,
                    });
                }
            }
        }
    }

    /// A selected dev body needs only its own branch values. The declaration
    /// record ends before the values and scratch types this evaluation appends.
    pub fn decide_body_branches(&mut self, f: usize) {
        if self.branch_base.is_some() {
            self.decide_item_branches(self.fns[f].at);
        }
    }

    fn decide_item_branches(&mut self, at: ItemRef) {
        let item = self.item(at);
        if item.range.has_errors || item.tree.node(item.root).kind == NodeKind::Constant {
            return;
        }
        for n in item.range.nodes.clone() {
            let n = NodeId(n);
            let want = match item.tree.node(n).kind {
                NodeKind::Match => None,
                NodeKind::If => Some(BOOL),
                NodeKind::Call => {
                    self.check_event_limit_arguments(at, n);
                    continue;
                }
                _ => continue,
            };
            let head = item.tree.children(n)[0];
            if item.tree.node(head).kind != NodeKind::ConditionLet {
                self.decide_branch(at, head, want);
            }
        }
    }

    fn decide_branch(&mut self, at: ItemRef, n: NodeId, want: Option<TyId>) {
        if let Some(values) = self.trial_constant(at, n, want) {
            self.constant_branches.insert((at, n), values);
        }
    }

    pub(super) fn trial_constant(
        &mut self,
        at: ItemRef,
        n: NodeId,
        want: Option<TyId>,
    ) -> Option<[ConstValue; Target::ALL.len()]> {
        let (refusals, gaps, parts) = (
            self.refusals.len(),
            self.gaps.len(),
            self.constant_parts.len(),
        );
        let mut cx = ConstCx {
            p: self,
            at,
            ascribing: false,
            target: None,
            targeted: false,
            early: false,
            constructor_types: None,
        };
        let value = cx.expr(n, want, true);
        let values = if cx.targeted {
            Target::ALL.map(|t| {
                cx.target = Some(t.index());
                cx.expr(n, want, true)
            })
        } else {
            [value; Target::ALL.len()]
        };
        let failed = refusals != self.refusals.len() || gaps != self.gaps.len();
        self.refusals.truncate(refusals);
        self.gaps.truncate(gaps);
        if !failed && values.iter().all(Option::is_some) {
            Some(values.map(Option::unwrap))
        } else {
            self.constant_parts.truncate(parts);
            None
        }
    }
}
