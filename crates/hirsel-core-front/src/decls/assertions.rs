//! OWN-4: check written assertions against exactly the type a consumer would see.
use super::*;
use rustc_hash::FxHashSet;

#[cfg(test)]
#[test]
fn derived_assertions_do_not_prove_a_cycle_or_cascade_from_one() {
    let (index, modules) = crate::tests::program_inputs(
        "type First: inert = Second\ntype Second: inert = First\ntype Dependent: plain { bad: First, list: List[u64] }\ntype Independent: plain { list: List[u64] }",
    );
    let p = Program::declare(&index, &modules);
    let facts: Vec<_> = p
        .refusals
        .iter()
        .map(|r| (r.rule.as_str(), r.primary.item))
        .collect();
    assert_eq!(facts, [("LANG-9", 0), ("OWN-4", 3)], "{:?}", p.refusals);
}

impl Program<'_> {
    /// Split the colon list before closing nominal promises under implication.
    pub(super) fn declaration_bounds(&mut self, at: ItemRef, list: NodeId, compact: bool) -> u16 {
        let item = self.item(at);
        let root = item.tree.node(item.root).kind;
        let decl = DeclId(self.decls.len() as u32);
        let (mut promised, mut asserted) = (0, 0);
        for &node in item.tree.children(list) {
            let token = item.tree.node(node).token.unwrap();
            let bit = bound_bit(item.tree.token_text(item.text, token));
            if bit & (PLAIN | INERT | NOALLOC_DROP | ENCODED) != 0 {
                if asserted & bit == 0 {
                    self.pending.push(Pending::Assertion {
                        decl,
                        bit,
                        site: self.site(at, node),
                    });
                    asserted |= bit;
                }
            } else {
                if bit == CODEC
                    && (compact || matches!(root, NodeKind::ResourceType | NodeKind::ScopedType))
                {
                    self.refusals.push(refusal(
                        "OWN-4",
                        self.site(at, node),
                        "a resource, region or scoped definition cannot declare codec",
                    ));
                }
                promised |= implied(bit);
            }
        }
        promised
    }

    pub(super) fn check_assertions(&mut self, assertions: &[(DeclId, u16, Site)]) {
        if assertions.is_empty() {
            return;
        }
        let invalid: FxHashSet<_> = self
            .refusals
            .iter()
            .map(|r| r.primary)
            .chain(self.gaps.iter().map(|g| g.site))
            .chain(self.resource_refusals.iter().map(|r| r.site))
            .map(|s| (s.module, s.source, s.item))
            .collect();
        let mut types = Local::new(&self.types);
        for &(id, bit, site) in assertions {
            if !invalid.is_empty() && self.invalid_assertion_input(id, &invalid) {
                continue;
            }
            let decl = &self.decls[id.index()];
            let params: Vec<_> = decl.generics.iter().map(|g| g.bounds).collect();
            let ty = match decl.body {
                DeclBody::Alias(rhs) => rhs, // already expanded, in these formals' slots
                _ => {
                    let args = decl
                        .generics
                        .iter()
                        .enumerate()
                        .map(|(i, g)| {
                            types.mk(if g.region {
                                TyKind::Region(Root::Generic(i as u32))
                            } else {
                                TyKind::Param(i as u32)
                            })
                        })
                        .collect();
                    types.mk(TyKind::Adt(id, args))
                }
            };
            let missing = |ty| missing_bounds(&self.decls, &types, ty, &params, bit) != 0;
            if !missing(ty) {
                continue;
            }
            let name = bound_names(bit);
            let mut cause = decl.site;
            let mut obstacle = ty;
            let mut subject = format!("type `{}`", decl.path.0.name);
            if bit == NOALLOC_DROP
                && let Some(f) = decl.finalizer.filter(|&f| !self.fns[f as usize].noalloc)
            {
                cause = self.fns[f as usize].site;
                subject = "the declared finalizer".into();
            } else if let Some(field) = decl.all_fields().find(|f| missing(f.ty)) {
                cause = field.site;
                obstacle = field.ty;
                subject = format!(
                    "field `{}` ({})",
                    field.name,
                    canonical(&self.decls, &types, obstacle)
                );
            } else if let DeclBody::Alias(_) = decl.body {
                let item = self.item(decl.at);
                if let Some(&rhs) = item.tree.children(item.root).last() {
                    cause = self.site(decl.at, rhs);
                }
                subject = format!("aliased type `{}`", canonical(&self.decls, &types, ty));
            }
            // Explain an opaque dependency using only the conditions its image exports.
            if let TyKind::Adt(d, args) = types.kind(obstacle)
                && self.decls[d.index()].opaque
                && let Some((i, _)) = args.iter().enumerate().find(|(i, arg)| {
                    let summary = &self.decls[d.index()].summary;
                    let conditions = match bit {
                        PLAIN => summary.inline_params.contains(*i),
                        INERT | NOALLOC_DROP => summary.holds_params.contains(*i),
                        PACKED | STREAMABLE => summary.encoding_params
                            [usize::from(bit == STREAMABLE)]
                        .contains(&(*i as u32)),
                        _ => false,
                    };
                    conditions && missing(**arg)
                })
            {
                subject.push_str(&format!(" requires `{name}` of type argument {}", i + 1));
            }
            let actual = match bit {
                PLAIN => format!(
                    "{} kind",
                    kind(&self.decls, &types, obstacle, &params).keyword()
                ),
                INERT => {
                    let held = holds_of(&self.decls, &types, obstacle, &mut bounded(&params));
                    let categories: Vec<_> = [
                        (H_RESOURCE, "resource"),
                        (H_CAPABILITY, "capability"),
                        (H_SCOPED, "scoped value"),
                        (H_REGION, "region"),
                        (H_OPAQUE, "opaque owner"),
                        (H_RAW_HANDLE, "raw handle"),
                    ]
                    .into_iter()
                    .filter(|(b, _)| held & b != 0)
                    .map(|(_, n)| n)
                    .collect();
                    format!("may hold {}", categories.join(", "))
                }
                NOALLOC_DROP => "cleanup may reach an admitting finalizer".into(),
                _ => format!("no {name} encoding"),
            };
            let mut r = refusal(
                "OWN-4",
                site,
                format!("cannot assert `{name}`: {subject}: {actual}"),
            )
            .with_comparison(actual, name);
            r.causal.push(hirsel_core_resolve::Cause::declared(cause));
            self.refusals.push(r);
        }
    }

    // Recovery types and partial summaries are not evidence for or against a property.
    // Only walk dependencies on an already-refused input; an unrelated bad item must
    // not suppress the independently decidable assertions.
    fn invalid_assertion_input(
        &self,
        root: DeclId,
        invalid: &FxHashSet<(
            hirsel_core_resolve::ModuleId,
            Option<hirsel_core_resolve::SourceId>,
            u32,
        )>,
    ) -> bool {
        let mut seen = FxHashSet::default();
        let mut todo = vec![root];
        while let Some(id) = todo.pop() {
            if id.index() < self.decls.base_len() || !seen.insert(id) {
                continue;
            }
            let d = &self.decls[id.index()];
            if d.summary.cycle || invalid.contains(&(d.site.module, d.site.source, d.site.item)) {
                return true;
            }
            todo.extend(
                self.items[d.at.module as usize][d.at.item as usize]
                    .resolution
                    .names
                    .iter()
                    .filter_map(|u| {
                        let Target::Definition(d) = u.target else {
                            return None;
                        };
                        match self.by_definition[d.0 as usize] {
                            Some(Def::Type(id)) => Some(id),
                            _ => None,
                        }
                    }),
            );
        }
        false
    }
}
