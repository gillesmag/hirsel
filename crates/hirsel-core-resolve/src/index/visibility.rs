use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    Module,
    Package,
    Public,
}

impl DefinitionKind {
    pub fn of_node(node: NodeKind) -> Option<Self> {
        match node {
            NodeKind::Function => Some(Self::Function),
            NodeKind::Constant => Some(Self::Constant),
            NodeKind::TypeDecl | NodeKind::ResourceType | NodeKind::ScopedType => Some(Self::Type),
            NodeKind::CloneHook => Some(Self::Clone),
            _ => None,
        }
    }
}

impl Visibility {
    pub fn of_item(item: Item<'_>) -> Self {
        item.tree
            .children(item.root)
            .iter()
            .fold(Self::Module, |visibility, &child| {
                match item.tree.node(child).kind {
                    NodeKind::Public => Self::Public,
                    NodeKind::PackageVisibility => Self::Package,
                    _ => visibility,
                }
            })
    }

    pub fn visible_from(self, index: &NameIndex, owner: ModuleId, reader: ModuleId) -> bool {
        match self {
            Self::Module => owner == reader,
            Self::Package => index.module_package(owner) == index.module_package(reader),
            Self::Public => true,
        }
    }

    /// Projecting a field from a value does not name its type. Existing public
    /// functions can return transparent module-private records. The package
    /// boundary still applies to a package-visible record reached through one.
    pub fn fields_visible_from(
        self,
        index: &NameIndex,
        owner: ModuleId,
        reader: ModuleId,
        opaque: bool,
    ) -> bool {
        owner == reader
            || !opaque && (self == Self::Module || self.visible_from(index, owner, reader))
    }

    pub fn is_public(self) -> bool {
        self == Self::Public
    }
}

impl NameIndex {
    pub fn visible_from(&self, definition: &Definition, reader: ModuleId) -> bool {
        definition
            .visibility
            .visible_from(self, definition.site.module, reader)
    }

    pub fn representation_visible_from(&self, definition: &Definition, reader: ModuleId) -> bool {
        self.visible_from(definition, reader)
            && (!definition.opaque || definition.site.module == reader)
    }

    pub fn outward(&self) -> Vec<bool> {
        self.definitions
            .iter()
            .map(|d| d.visibility.is_public())
            .collect()
    }
    pub fn constructor_candidates(
        &self,
        from: ModuleId,
        name: Symbol,
    ) -> impl Iterator<Item = DefinitionId> + '_ {
        let own = self.module_package(from);
        let variants = self.variants(name).filter(move |&id| {
            let d = self.get(id);
            self.representation_visible_from(d, from)
                && self.reachable_from(own, self.module_package(d.site.module))
        });
        let member = self.member_row(from, name, Namespace::Type, true);
        let prelude = self
            .prelude_row(name, Namespace::Type, true)
            .filter(|&(id, _)| member.map(|(local, _)| local) != Some(id));
        let records = member
            .into_iter()
            .chain(prelude)
            .filter(|&(_, d)| d.variants.start == d.variants.end)
            .map(|(id, _)| id);
        variants.chain(records)
    }
}
