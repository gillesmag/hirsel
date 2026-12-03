use super::{DefinitionId, Resolver};

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn private_reference(
        &self,
        refusal: crate::Refusal,
        d: &crate::Definition,
    ) -> crate::Refusal {
        let declared = match d.visibility {
            crate::Visibility::Package => "package-visible definition",
            _ => "private definition",
        };
        let required = if self.index.module_package(d.site.module) == self.package {
            "package-visible or public definition across module boundary"
        } else {
            "public definition across package boundary"
        };
        refusal.with_comparison(declared, required)
    }

    // The installed Store may fund the append-only cursor observer before
    // entering the recorded call. Applications cannot construct its handle.
    pub(super) fn witness_access(&self, id: DefinitionId) -> bool {
        let callee = self.index.definition_path(id);
        let caller = self.index.module_path(self.module);
        callee.is_core("log.samples")
            && self.index.supplied_by_toolchain(&caller.package)
            && caller.package.package_is("store", "1")
            && caller.modules == ["store"]
    }
    // SEM-10 storage fingerprints order a group's members by type text; only std's
    // codec reads it. A bare package name is the toolchain's, so no other package
    // is std@1 whether std is installed or read from source.
    pub(super) fn type_text_access(&self, id: DefinitionId) -> bool {
        let callee = self.index.definition_path(id);
        let caller = self.index.module_path(self.module);
        callee.is_core("code.type_text")
            && caller.package.package_is("std", "1")
            && caller.modules == ["codec"]
    }
    // The parser only admits a dollar in compiler-generated items. The codec
    // derive calls private protocol functions in std's codec module.
    pub(super) fn derive_access(&self, id: DefinitionId) -> bool {
        let Some(token) = self.item.tree.node(self.item.root).token else {
            return false;
        };
        let item = self.index.symbols.text(self.item.symbol(token));
        let Some((_, operation)) = item.rsplit_once('$') else {
            return false;
        };
        let path = self.index.definition_path(id);
        if !path.package_is("std", "1") || path.0.modules != ["codec"] {
            return false;
        }
        match operation {
            "codec" => matches!(path.0.name.as_str(), "storage_make" | "storage_checked"),
            "decode" => matches!(path.0.name.as_str(), "invalid_at" | "duplicate_at"),
            "schema" => matches!(
                path.0.name.as_str(),
                "storage_mode"
                    | "storage_via"
                    | "storage_via_was"
                    | "storage_via_body"
                    | "storage_to"
                    | "storage_field_end"
            ),
            _ => false,
        }
    }
}
