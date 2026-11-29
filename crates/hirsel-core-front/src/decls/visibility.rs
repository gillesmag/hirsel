//! Check exposed type spellings before alias expansion erases their names.
use super::{DeclBody, DeclId, TypeDecl, Visit};
use crate::{Def, ItemRef, Program, refusal};
use hirsel_core_resolve::{Cause, DefinitionId, Target, Visibility};
use hirsel_core_syntax::{NodeId, NodeKind};

/// One witness per restriction. Public APIs predating package visibility may
/// mention module-private types, so the two restrictions are independent.
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize, Debug)]
pub(crate) struct Exposure {
    module: Option<DefinitionId>,
    package: Option<DefinitionId>,
}

impl Program<'_> {
    pub(crate) fn exposed_type(
        &mut self,
        at: ItemRef,
        node: NodeId,
        visibility: Visibility,
    ) -> Exposure {
        let item = self.item(at);
        let mut exposure = Exposure::default();
        if item.tree.node(node).kind == NodeKind::TypePath
            && let Some(&Target::Definition(id)) = self.target(at, node)
            && let Some(Def::Type(d)) = self.by_definition[id.0 as usize]
        {
            let ty = &self.decls[d.index()];
            exposure = ty
                .extra
                .as_ref()
                .map_or(Exposure::default(), |e| e.alias_exposure);
            match ty.visibility {
                Visibility::Module => exposure.module = Some(id),
                Visibility::Package => exposure.package = Some(id),
                Visibility::Public => {}
            }
            let hidden = match visibility {
                Visibility::Public => exposure.package,
                Visibility::Package => exposure.module,
                Visibility::Module => None,
            };
            if let Some(hidden) = hidden {
                let mut error = refusal(
                    "PROG-2",
                    self.site(at, node),
                    format!(
                        "signature exposes narrower type `{}`",
                        self.index.definition_path(hidden)
                    ),
                );
                error
                    .causal
                    .push(Cause::declared(self.index.get(hidden).site));
                self.refusals.push(error);
            }
        }
        for &child in item.tree.children(node) {
            let part = self.exposed_type(at, child, visibility);
            exposure.module = exposure.module.or(part.module);
            exposure.package = exposure.package.or(part.package);
        }
        exposure
    }

    pub(crate) fn check_exposed_type(&mut self, at: ItemRef, node: NodeId, visibility: Visibility) {
        if visibility != Visibility::Module {
            self.exposed_type(at, node, visibility);
        }
    }
}

impl Exposure {
    pub(crate) fn restricted(self) -> bool {
        self.module.is_some() || self.package.is_some()
    }
}

impl Program<'_> {
    pub(crate) fn representation_visible(&self, at: ItemRef, decl: &TypeDecl) -> bool {
        let reader = self.modules[at.module as usize].id;
        decl.representation_visible_from(self.index, reader)
    }

    pub(crate) fn fields_visible(&self, at: ItemRef, decl: &TypeDecl) -> bool {
        decl.visibility.fields_visible_from(
            self.index,
            decl.site.module,
            self.modules[at.module as usize].id,
            decl.opaque,
        )
    }

    /// Whether a declaration is an alias, read from its syntax (LANG-9).
    pub(super) fn is_alias(&self, d: DeclId, decl: &TypeDecl) -> bool {
        if self.alias_visit(d) == Visit::Done as u8 {
            return matches!(decl.body, DeclBody::Alias(_));
        }
        let item = self.item(decl.at);
        item.tree.children(item.root).iter().any(|&c| {
            matches!(
                item.tree.node(c).kind,
                NodeKind::TypePath
                    | NodeKind::TypeArguments
                    | NodeKind::UnitType
                    | NodeKind::GroupType
                    | NodeKind::TupleType
                    | NodeKind::CallableType
                    | NodeKind::OwnCallableType
                    | NodeKind::ScopedCallableType
                    | NodeKind::Anchor
            )
        })
    }
}

impl TypeDecl {
    pub(crate) fn representation_refusal(&self) -> String {
        let name = &self.path.0.name;
        if self.opaque {
            format!("`{name}` is opaque outside its module")
        } else {
            format!("`{name}` is private here")
        }
    }

    pub(crate) fn representation_visible_from(
        &self,
        index: &hirsel_core_resolve::NameIndex,
        from: hirsel_core_resolve::ModuleId,
    ) -> bool {
        self.site.module == from
            || !self.opaque && self.visibility.visible_from(index, self.site.module, from)
    }
}
