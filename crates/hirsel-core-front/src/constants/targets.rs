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
        let (refusals, parts, strings) = (
            self.refusals.len(),
            self.constant_parts.len(),
            self.constant_strings.len(),
        );
        let mut constructor_types = BTreeSet::new();
        let (value, targeted) =
            self.evaluate_at(at, expr, ty, string, None, &mut constructor_types);
        if !targeted {
            if value.is_none() {
                self.constant_parts.truncate(parts);
                self.constant_strings.truncate(strings);
            }
            self.constants[i].value = value;
            self.constants[i].constructor_types = constructor_types;
            return;
        }
        self.refusals.truncate(refusals);
        self.constant_parts.truncate(parts);
        self.constant_strings.truncate(strings);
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
                self.constant_parts.truncate(parts);
                self.constant_strings.truncate(strings);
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
        self.check_all_event_limits();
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

    /// A selected body needs only its own branch values. The declaration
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
        let (refusals, gaps, parts, strings) = (
            self.refusals.len(),
            self.gaps.len(),
            self.constant_parts.len(),
            self.constant_strings.len(),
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
            cx.p.refusals.truncate(refusals);
            cx.p.gaps.truncate(gaps);
            cx.p.constant_parts.truncate(parts);
            cx.p.constant_strings.truncate(strings);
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
            self.constant_strings.truncate(strings);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_case_name<'a>(p: &'a Program<'_>, value: ConstValue) -> &'a str {
        let TyKind::Adt(decl_id, _) = *p.types.kind(value.ty) else {
            panic!("expected target.Os ADT, got {:?}", p.types.kind(value.ty));
        };
        let DeclBody::Variant(cases) = &p.decls[decl_id.index()].body else {
            panic!("expected variant body");
        };
        let ConstData::Fields {
            case: Some(case), ..
        } = value.data
        else {
            panic!("expected variant case data, got {:?}", value.data);
        };
        &cases[case as usize].name
    }

    fn assert_pair_targets(p: &Program<'_>, targets: &[ConstValue; Target::ALL.len()]) {
        for target in Target::ALL {
            let ConstData::Fields {
                start,
                len: 2,
                case: None,
            } = targets[target.index()].data
            else {
                panic!("expected 2-field tuple for {target:?}");
            };
            let first = p.constant_parts[start as usize];
            let second = p.constant_parts[start as usize + 1];
            assert_eq!(first.data, ConstData::Bits(7), "for {target:?}");
            assert_eq!(
                os_case_name(p, second),
                target.source_os(),
                "for {target:?}"
            );
        }
    }

    #[test]
    fn constant_evaluation_and_trial_rollback_without_truncating_targets() {
        let (base_index, base_modules) = crate::tests::program_inputs("");
        let base = Program::declare(&base_index, &base_modules);
        let base_parts = base.constant_parts.len();
        let base_strings = base.constant_strings.len();

        // Targeted constants: untargeted probe must roll back strings/parts, while
        // every target in Target::ALL keeps its own parts intact.
        let (index, modules) = crate::tests::program_inputs(
            "const FLAG: bool = (\"probe-a\" == \"probe-a\") && target.os == (Linux : target.Os)\n\
             const PAIR: (u8, target.Os) = (7u8, target.os)\n",
        );
        let p = Program::declare(&index, &modules);
        assert!(
            p.refusals.is_empty() && p.gaps.is_empty(),
            "{:?} {:?}",
            p.refusals,
            p.gaps
        );
        assert_eq!(
            p.constant_strings.len() - base_strings,
            2 * Target::ALL.len(),
            "probe strings leaked into constant_strings"
        );
        assert_eq!(
            p.constant_parts.len() - base_parts,
            2 * Target::ALL.len(),
            "probe parts leaked into constant_parts"
        );
        let pair = p
            .constants
            .iter()
            .find(|c| c.path.0.name == "PAIR")
            .unwrap()
            .targets
            .expect("PAIR is target-dependent");
        assert_pair_targets(&p, &pair);

        // Failing targeted constants must roll back both probe and partial-target allocations.
        let (index, modules) = crate::tests::program_inputs(
            "const MAC: bool = target.os == (Macos : target.Os)\n\
             const BAD_STR: bool = (\"dead-a\" == \"dead-a\") && MAC && 1u8 / 0u8 == 0u8\n\
             const BAD_PAIR: (u8, bool) = (7u8, MAC && 1u8 / 0u8 == 0u8)\n",
        );
        let p = Program::declare(&index, &modules);
        assert_eq!(p.refusals.len(), 2, "{:?}", p.refusals);
        assert_eq!(
            p.constant_strings.len() - base_strings,
            0,
            "failing targeted constant leaked constant_strings"
        );
        assert_eq!(
            p.constant_parts.len() - base_parts,
            0,
            "failing targeted constant leaked constant_parts"
        );

        // Constant branch trials: targeted branches roll back probe allocations only and
        // preserve per-target parts; failing non-constant trials roll back everything.
        let (index, modules) = crate::tests::program_inputs(
            "fn branches(x: bool) -> u8 {\n\
                 let a = if (\"branch-a\" == \"branch-a\") && target.os == (Linux : target.Os) { 1u8 } else { 0u8 }\n\
                 let b = match (7u8, target.os) {\n\
                     (7u8, _) => 2u8\n\
                     _ => 0u8\n\
                 }\n\
                 let c = if (\"fail-a\" == \"fail-a\") && x { 3u8 } else { 0u8 }\n\
                 let d = match (9u8, x) {\n\
                     (9u8, true) => 4u8\n\
                     _ => 0u8\n\
                 }\n\
                 a + b + c + d\n\
             }\n",
        );
        let mut p = Program::declare(&index, &modules);
        assert!(
            p.refusals.is_empty() && p.gaps.is_empty(),
            "{:?} {:?}",
            p.refusals,
            p.gaps
        );
        let parts_before = p.constant_parts.len();
        let strings_before = p.constant_strings.len();
        p.prepare_constant_branches(true);
        assert_eq!(
            p.constant_strings.len() - strings_before,
            2 * Target::ALL.len(),
            "branch trial leaked probe or failed constant_strings"
        );
        assert_eq!(
            p.constant_parts.len() - parts_before,
            2 * Target::ALL.len(),
            "branch trial leaked probe or failed constant_parts"
        );
        let pair_branch = p
            .constant_branches
            .values()
            .find(|values| {
                matches!(
                    values[0].data,
                    ConstData::Fields {
                        len: 2,
                        case: None,
                        ..
                    }
                )
            })
            .expect("targeted tuple match scrutinee recorded");
        assert_pair_targets(&p, pair_branch);
    }
}
