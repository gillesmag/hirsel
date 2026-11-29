//! The selected package's typed release exports.
use crate::{CheckProduct, ContentHash, DefPath, NativeStop, Reachable};
use hirsel_core_front::{Program, TyKind};
use hirsel_core_resolve::SourceId;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

pub(crate) use hirsel_core_resolve::{ProgramExport, ProgramExportRole};

pub(crate) fn adapter_identity(member: &hirsel_core_ir::Identity) -> hirsel_core_ir::Identity {
    let mut adapter = member.clone();
    adapter.definition.0.name.push_str("$pack_export");
    adapter
}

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
    product: &mut CheckProduct,
    test_sources: impl Iterator<Item = SourceId>,
) -> io::Result<()> {
    let Some(exports) = exports else {
        return Ok(());
    };
    if let Some(fd) = program
        .entry
        .as_ref()
        .and_then(|path| program.function(path))
        && !fd.visibility.is_public()
    {
        return Err(io::Error::other(
            "program entry requires a pub fn in the program sources",
        ));
    }
    if exports.is_empty() {
        return Ok(());
    }
    let test_sources: BTreeSet<_> = test_sources.collect();
    let public: BTreeSet<_> = program
        .index
        .definitions()
        .filter(|(_, def)| {
            def.visibility.is_public()
                && !def.site.source.is_some_and(|s| test_sources.contains(&s))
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
        let capabilities = function.params.iter().fold(0, |mask, p| {
            mask | crate::reachability::authority::held_capabilities(program, p.ty)
        });
        let digest = match export.role {
            ProgramExportRole::Replay => {
                let replay = matches!(program.types.kind(function.result),
                    TyKind::Adt(id, args) if args.len() == 2 && program.decls[id.index()].path == replay_type);
                if !replay
                    || function.body.is_none()
                    || function.generics.iter().any(|g| !g.region)
                    || !function.params.is_empty()
                    || !program.index.supplied_by_toolchain(&replay_type.0.package)
                {
                    return Err(fail(
                        "Replay requires fn() -> runner.ReplayEntry[G, H] from the toolchain runner",
                    ));
                }
                hirsel_core_front::Emitter::new()
                    .replay_factory_digest(program, function.callable)
                    .ok_or_else(|| fail("Replay requires a closed factory signature"))?
            }
            ProgramExportRole::Publish => {
                if capabilities != 0 {
                    return Err(fail("Publish cannot take a capability parameter"));
                }
                product
                    .pack_exports
                    .get(&export.path)
                    .ok_or_else(|| fail("Publish requires an admitted PACK-15 signature"))?
                    .signature
            }
        };
        product.export_declarations.insert(
            export.path.clone(),
            hirsel_core_ir::normal::ExportDeclaration {
                public: true,
                waits: function.waits,
                parameters: u32::try_from(function.params.len())
                    .map_err(|_| fail("export has too many source parameters"))?,
                capability_kinds: capabilities,
                adapter: digest,
            },
        );
    }
    Ok(())
}

impl CheckProduct {
    pub(crate) fn collect_pack_export(&mut self, program: &Program<'_>, item: usize) {
        let fd = &program.fns[item];
        if fd.body.is_none()
            || fd.is_test
            || fd.drop_of.is_some()
            || fd.clone_of.is_some()
            || fd.has_region_parameters
            || fd.generics.iter().any(|g| !g.region)
        {
            return;
        }
        let mut emitter = hirsel_core_front::Emitter::new();
        if let Some(meta) = emitter.emit_pack_export(program, item, &[]) {
            emitter.seal();
            self.pack_exports.insert(
                fd.path.clone(),
                PackExportDecl {
                    path: fd.path.clone(),
                    adapter_symbol: meta.adapter_symbol,
                    entry_identity: meta.entry_identity,
                    descriptor_symbol: meta.descriptor_symbol,
                    signature: meta.signature,
                    waits: meta.waits,
                    module: Arc::new(emitter.module),
                },
            );
        }
    }

    pub(crate) fn walk_program_exports(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &crate::NativeOptions,
        mut visit: impl FnMut(&str, &ProgramExport, &Reachable<'_>) -> Result<(), NativeStop>,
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
        for (name, export) in self.program_exports.iter().flatten() {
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
            visit(name, export, &reach)?;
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
