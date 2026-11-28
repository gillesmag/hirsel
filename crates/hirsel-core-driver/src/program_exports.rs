//! The selected package's typed release exports.
use crate::{CheckProduct, ContentHash, DefPath, NativeStop, Reachable};
use hirsel_core_front::{Program, TyKind};
use hirsel_core_resolve::SourceId;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

pub(crate) use hirsel_core_resolve::{ProgramExport, ProgramExportRole};

/// PACK-14/15 export metadata and sealed adapter CoreIR for a closed top-level function.
#[derive(Clone)]
pub struct PackExportDecl {
    pub path: DefPath,
    pub adapter_symbol: String,
    pub entry_identity: ContentHash,
    pub descriptor_symbol: Option<String>,
    pub signature: ContentHash,
    pub waits: bool,
    pub module: Arc<hirsel_core_ir::Module>,
}

pub(crate) fn declared(request: &crate::CheckRequest) -> Option<BTreeMap<String, ProgramExport>> {
    request
        .entry
        .as_ref()
        .and_then(|entry| {
            request
                .inputs
                .packages
                .iter()
                .find(|package| package.package == entry.0.package)
        })
        .and_then(|package| package.namespace.as_ref())
        .map(|namespace| namespace.program_exports.clone())
}

pub(crate) fn check(
    exports: Option<&BTreeMap<String, ProgramExport>>,
    program: &Program<'_>,
    product: &CheckProduct,
    test_sources: impl Iterator<Item = SourceId>,
) -> io::Result<()> {
    let Some(exports) = exports.filter(|rows| !rows.is_empty()) else {
        return Ok(());
    };
    let test_sources: BTreeSet<_> = test_sources.collect();
    let public: BTreeSet<_> = program
        .index
        .definitions()
        .filter(|(_, def)| {
            def.public && !def.site.source.is_some_and(|s| test_sources.contains(&s))
        })
        .map(|(id, _)| program.index.definition_path(id))
        .collect();
    let replay_type = DefPath::from_full("runner@1/runner/ReplayEntry").unwrap();
    for (name, export) in exports {
        let fail = |reason| io::Error::other(format!("program.exports.{name}: {reason}"));
        if name.is_empty() || name == "main" || program.entry.as_ref() == Some(&export.path) {
            return Err(fail("main is reserved for the Serve export"));
        }
        let Some(function) = program
            .function(&export.path)
            .filter(|_| public.contains(&export.path))
        else {
            return Err(fail("export requires a pub fn in the program sources"));
        };
        if function.waits {
            return Err(fail("export must not be waits"));
        }
        match export.role {
            ProgramExportRole::Replay => {
                let replay = matches!(program.types.kind(function.result),
                    TyKind::Adt(id, args) if args.len() == 2 && program.decls[id.index()].path == replay_type);
                if !replay
                    || !function.params.is_empty()
                    || !program.index.supplied_by_toolchain(&replay_type.0.package)
                {
                    return Err(fail(
                        "Replay requires fn() -> runner.ReplayEntry[G, H] from the toolchain runner",
                    ));
                }
            }
            ProgramExportRole::Publish => {
                if function
                    .params
                    .iter()
                    .any(|p| crate::reachability::authority::holds_capability(program, p.ty))
                {
                    return Err(fail("Publish cannot take a capability parameter"));
                }
            }
        }
        if !product.pack_exports.contains_key(&export.path) {
            return Err(fail("export requires a closed PACK-15 signature"));
        }
    }
    Ok(())
}

impl CheckProduct {
    pub(crate) fn check_program_export_reach(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &crate::NativeOptions,
    ) -> Result<(), NativeStop> {
        let instances = reached.require()?;
        if self
            .native_entry
            .as_ref()
            .is_none_or(|(path, _)| path != entry)
        {
            return Ok(());
        }
        let registers_place = instances.iter().any(|identity| {
            let definition = &identity.definition.0;
            definition
                .is_toolchain_registration(self.index.supplied_by_toolchain(&definition.package))
        });
        if registers_place && self.program_exports.is_none() {
            return Err(NativeStop::Entry(
                "a Place must use a hirsel.hcfg package manifest".into(),
            ));
        }
        let may_replay = crate::native_entry::reaches_place(
            instances.iter().map(|identity| &identity.definition),
            |package| self.index.supplied_by_toolchain(package),
        );
        let mut foreign = reached.foreign_functions().next().is_some();
        let mut replay = false;
        for export in self.program_exports.iter().flat_map(BTreeMap::values) {
            if &export.path == entry {
                return Err(NativeStop::Entry(
                    "program.exports: the selected entry has role Serve".into(),
                ));
            }
            if export.role == ProgramExportRole::Replay {
                if !may_replay {
                    continue;
                }
                replay = true;
            }
            let reach = self.reachable_recipe(&export.path, options)?;
            reach.require()?;
            foreign |= reach.foreign_functions().next().is_some();
        }
        if foreign && replay {
            return Err(NativeStop::Entry(
                "program.exports: a release reaching foreign code cannot declare a Replay export"
                    .into(),
            ));
        }
        Ok(())
    }
}
