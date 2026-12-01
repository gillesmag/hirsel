//! Bind a data schema to the declarations selected by normal name resolution.
use super::*;
use hirsel_data::{Descriptor, ErrorKind, ReadFault, ResolvedType};

/// The authored syntax and original type-path bindings of a declaration.
pub trait DataDeclarations: Sync {
    fn data_item(&self, at: ItemRef) -> Item<'_>;
    fn data_target(&self, at: ItemRef, node: NodeId) -> Option<Target>;
}

impl DataDeclarations for Program<'_> {
    fn data_item(&self, at: ItemRef) -> Item<'_> {
        self.item(at)
    }

    fn data_target(&self, at: ItemRef, node: NodeId) -> Option<Target> {
        self.target(at, node).copied()
    }
}

impl Program<'_> {
    /// Describe an authored concrete record in a checked program. The document
    /// uses the caller's module alias. Other modules retain their full identities.
    pub fn data_descriptor(&self, root: &DefPath, alias: &str) -> Result<Descriptor, ReadFault> {
        self.data_schema(root, alias)
            .map(|(descriptor, _)| descriptor)
    }

    /// [`Self::data_descriptor`], with the declaration of each descriptor type.
    pub fn data_schema(
        &self,
        root: &DefPath,
        alias: &str,
    ) -> Result<(Descriptor, Vec<DeclId>), ReadFault> {
        let Some(Def::Type(root_id)) = self.def(root) else {
            return Err(ReadFault::resource(ErrorKind::Invalid(
                "data root declaration is unavailable",
            )));
        };
        let owner = |id: DeclId| -> &dyn DataDeclarations {
            if id.index() < self.decls.base_len() {
                self.library_data.expect("library declarations")
            } else {
                self
            }
        };
        let item = |id: DeclId| owner(id).data_item(self.decls[id.index()].at);
        Descriptor::lower_resolved(
            alias,
            root_id,
            self.schema_limits,
            item,
            |id, node| match owner(id).data_target(self.decls[id.index()].at, node)? {
                Target::Builtin(symbol) => {
                    Some(ResolvedType::Core(self.index.symbols.text(symbol)))
                }
                Target::Definition(def) => {
                    let Def::Type(d) = self.by_definition[def.0 as usize]? else {
                        return None;
                    };
                    let decl = &self.decls[d.index()];
                    if is_core_prelude(&decl.path, &[]) {
                        return Some(ResolvedType::Core(&decl.path.0.name));
                    }
                    let path = &decl.path.0;
                    let module = if path.package == root.0.package && path.modules == root.0.modules
                    {
                        alias.into()
                    } else {
                        format!(
                            "{}@{}/{}",
                            path.package.name,
                            path.package.version,
                            path.modules.join(".")
                        )
                    };
                    Some(ResolvedType::Nominal { module, item: d })
                }
                _ => None,
            },
        )
    }
}

#[cfg(test)]
#[path = "data_descriptor_tests.rs"]
mod tests;
