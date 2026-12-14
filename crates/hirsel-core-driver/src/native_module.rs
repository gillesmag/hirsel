//! `--emit module`: a build's checked units as one `.hirsel-mod` (PACK-2), linked in
//! this process with no linker and no runtime archive.
use crate::native::NativeOptions;
use crate::prelude::*;
use crate::{CheckProduct, NativeStop, PackExportDecl};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::Identity;
use hirsel_core_layout::{Arch, Target};
use hirsel_native_link::module_link as link;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

#[path = "native_module/activation.rs"]
pub(in crate::native) mod activation;

pub(in crate::native) fn baseline_fma(target: Target) -> Option<&'static [u8]> {
    match target.arch() {
        Arch::X86_64 => Some(include_bytes!(concat!(env!("OUT_DIR"), "/baseline-fma.o"))),
        Arch::Aarch64 => None,
    }
}

pub(crate) fn toolchain_identity(triple: &str, abi: ContentHash) -> ContentHash {
    let helpers = Target::from_triple(triple)
        .and_then(baseline_fma)
        .unwrap_or_default();
    ContentHash::of_parts(
        "hirsel.module-toolchain.v2",
        [triple.as_bytes(), &abi.0, helpers],
    )
}

fn build_error(error: impl std::fmt::Display) -> NativeStop {
    NativeStop::Link(format!("module: {error}"))
}

pub(crate) trait NativeModuleExport {
    fn link_root(&self) -> link::Root<'_>;
}

impl NativeModuleExport for PackExportDecl {
    fn link_root(&self) -> link::Root<'_> {
        link::Root {
            role: if self.activation.is_some() {
                hirsel_mod::EntryRole::Activation
            } else {
                hirsel_mod::EntryRole::Callable
            },
            identity: Some(self.entry_identity),
            symbol: &self.adapter_symbol,
            descriptor: self.descriptor_symbol.as_deref(),
            signature: self.signature,
            waits: self.waits,
        }
    }
}

fn emit_export_adapter(
    export: &PackExportDecl,
    options: &NativeOptions,
    glue: &mut super::glue::Transient,
) -> Result<Vec<u8>, NativeStop> {
    emit_adapter(export, options, &export.adapter_symbol, glue)
}

fn emit_adapter(
    export: &PackExportDecl,
    options: &NativeOptions,
    symbol: &str,
    glue: &mut super::glue::Transient,
) -> Result<Vec<u8>, NativeStop> {
    let instance = export
        .module
        .identity(export.module.functions[export.adapter.index()].instance);
    let object_key = ContentHash::of_parts(
        "hirsel.pack-export-object.v1",
        [
            symbol.as_bytes(),
            &export.signature.0,
            options.target.as_bytes(),
        ],
    );
    let mut symbols = export.module.link_symbols();
    if let Some(name) = symbols
        .iter_mut()
        .find(|name| **name == export.adapter_symbol)
    {
        *name = symbol.to_owned();
    }
    let obj = super::emit_unit(
        &export.module,
        || symbols,
        options,
        object_key,
        &instance,
        glue,
    )
    .map_err(|message| NativeStop::Emit {
        definition: export.path.clone(),
        message,
    })?;
    Ok(obj.bytes)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pack(
    entry: &crate::native_entry::Plan<'_>,
    exports: &[&PackExportDecl],
    objects: &[super::ObjectProduct],
    options: &NativeOptions,
    sources: impl FnOnce() -> io::Result<(Arc<hirsel_core_ir::source::SourceMap>, Option<ContentHash>)>,
    build: ContentHash,
    store: &crate::Store,
    mut counters: crate::reach::ReachCounters,
    address: ContentHash,
    revisions: impl FnOnce() -> Result<BTreeMap<Identity, ContentHash>, NativeStop>,
) -> Result<super::Linked, NativeStop> {
    use super::{BuildProduct, Linked};
    let roots: Vec<_> = exports
        .iter()
        .map(|decl| {
            (
                decl.entry_identity,
                decl.signature,
                decl.activation.is_some(),
            )
        })
        .collect();
    let key = super::key(
        "hirsel.core-module.v3",
        &(build, entry, roots, hirsel_mod::abi()),
    )?;
    let revision = hirsel_core_ir::code_revision(address);
    let compiled = objects.iter().filter(|o| o.compiled).count();
    let (bytes, linked) = match store.get(key)? {
        Some(bytes) => (bytes, false),
        None => {
            let references = objects.iter().collect::<Vec<_>>();
            let members = match super::link_input::object_members(&references, &mut counters)? {
                Ok(members) => members,
                Err(refused) => return Ok(Linked::Damaged(refused, compiled, counters)),
            };
            let (sources, sources_key) = sources()?;
            let target = Target::from_triple(&options.target)
                .ok_or_else(|| build_error(format_args!("no target {}", options.target)))?;
            let keys: Vec<_> = objects.iter().map(|o| (o.identity, o.check)).collect();
            let (sources, _) =
                crate::native_entry::runtime_sources(&sources, sources_key, &members, &keys)?;
            let mut revisions: Vec<_> = revisions()?
                .into_iter()
                .map(|(id, hash)| (hirsel_core_ir::revision_symbol(id.digest()), hash.0))
                .collect();
            for export in exports {
                if let Some((idx, _)) = export
                    .module
                    .functions
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.pack_export)
                {
                    let root = export
                        .module
                        .revision_root(hirsel_core_ir::FuncId(idx as u32));
                    let sym = hirsel_core_ir::revision_symbol(root.identity().digest());
                    if !revisions.iter().any(|(s, _)| s == &sym) {
                        revisions.push((sym, revision.0));
                    }
                }
            }
            let support = entry
                .emit_module_support(target, &sources, &revisions)
                .map_err(build_error)?;
            let mut adapter_objects = Vec::with_capacity(exports.len());
            let mut glue = super::glue::Transient::default();
            glue.0.extend(
                objects
                    .iter()
                    .flat_map(|o| o.definitions.iter().map(|(id, _)| (*id, None))),
            );
            for export in exports {
                adapter_objects.push(emit_export_adapter(export, options, &mut glue)?);
            }
            adapter_objects.extend(glue.0.into_values().flatten());
            let header = hirsel_mod::Header {
                target,
                backend: match options.backend {
                    super::Backend::Cranelift => hirsel_mod::Backend::Cranelift,
                    super::Backend::Llvm => hirsel_mod::Backend::Llvm,
                },
                policy: u64::from(options.recording),
                abi: hirsel_mod::abi(),
                compiler: options.compiler.0,
                coreir: address,
                text_align: 64,
                data_align: 64,
                density: options.backend.density(),
            };
            let mut inputs: Vec<&[u8]> = vec![&support];
            inputs.extend(baseline_fma(target));
            inputs.extend(adapter_objects.iter().map(|b| b.as_slice()));
            inputs.extend(members.iter().map(|member| &member[..]));
            let roots: Vec<link::Root<'_>> = if exports.is_empty() {
                vec![link::Root {
                    role: hirsel_mod::EntryRole::Program,
                    identity: None,
                    symbol: entry.symbol(),
                    descriptor: None,
                    signature: entry.signature()?,
                    waits: false,
                }]
            } else {
                exports.iter().map(|decl| decl.link_root()).collect()
            };
            let site_bytes =
                crate::native_entry::encode_module_sources(&sources).map_err(build_error)?;
            let image = link::link(header, &inputs, &roots, site_bytes, None)
                .map_err(NativeStop::Module)?;
            let bytes = image.encode();
            (bytes, true)
        }
    };
    let module = hirsel_mod::Module::parse(&bytes)
        .map_err(|e| build_error(format_args!("the linked image is {e:?}")))?;
    let placement = exports
        .is_empty()
        .then(|| super::placement::ModulePlacement::program(&module, entry.identity()));
    if linked {
        store.put_keyed(key, &bytes)?;
    }
    let product = BuildProduct {
        debug_file: None,
        private_variants: objects.iter().map(|o| o.private_variants).sum(),
        executable: options.output.clone(),
        identity: key,
        address,
        recipe: None,
        assembly: None,
        placement,
        revision,
        compiled,
        linked,
        observation_mode: false,
        debug_lines: options.debug_lines,
        reach: counters,
        coverage: None,
    };
    match std::fs::write(&options.output, &bytes) {
        Ok(()) => Ok(Linked::Built(product)),
        Err(error) => Err(NativeStop::Output {
            product: Box::new(product),
            error,
        }),
    }
}

pub trait NativeModuleProduct {
    /// Emit the fixed host-tool adapter, its layout, and all reached native objects.
    fn store_retain_objects(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(), NativeStop>;

    /// Build a PACK-3 module for the selected closed roots. A callable exports its
    /// PACK-15 adapter. A sole Place registration selects the private activator.
    /// `meter` closes two stages: `module/codegen` (lowering and Cranelift or
    /// LLVM object code) and `module/encode` (the module link and its bytes).
    fn build_pack_module(
        &self,
        exports: &[crate::ExportSelection],
        options: &NativeOptions,
        meter: &mut crate::Meter,
    ) -> Result<Vec<u8>, NativeStop>;
}

impl NativeModuleProduct for CheckProduct {
    fn store_retain_objects(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(), NativeStop> {
        let mut options = options.clone();
        options.output_kind = hirsel_core_layout::OutputKind::Executable;
        options.observed = Some(Arc::new(crate::tool_inputs::module_toolchain(
            &options.target,
        )));
        let export = self
            .pack_exports
            .get(&crate::ExportSelection::plain(entry.clone()))
            .ok_or_else(|| build_error("missing Store retain adapter"))?;
        let layout = crate::program_exports::store_retain_layout(export, options.root_limit)
            .ok_or_else(|| {
                build_error("Store retain adapter has a different signature or layout")
            })?;
        let target = Target::from_triple(&options.target)
            .ok_or_else(|| build_error("unknown Store retain target"))?;
        let reached = self.reachable_objects(entry, &options)?;
        let instances = reached.require_native(self, entry, &options)?;
        let mut items = BTreeSet::new();
        for instance in instances {
            items.extend(reached.materialized.items(instance)?);
        }
        let rows = self.link_rows(None, &[], &items.into_iter().collect::<Vec<_>>(), false)?;
        let sources = self.source_map(&rows)?;
        let revisions = reached
            .revisions()?
            .into_iter()
            .map(|(id, hash)| (hirsel_core_ir::revision_symbol(id.digest()), hash.0))
            .collect::<Vec<_>>();
        let support =
            crate::native_entry::emit_store_retain_support(target, &sources, &revisions, layout)
                .map_err(build_error)?;
        let (mut objects, _) = self.emit_reached(entry, &reached, &options)?;
        let defs = super::glue::collect(&objects);
        let mut glue = super::glue::Transient(defs.keys().map(|k| (*k, None)).collect());
        objects.extend(defs.into_values());
        let refs = objects.iter().collect::<Vec<_>>();
        let members =
            super::link_input::object_members(&refs, &mut crate::reach::ReachCounters::default())?
                .map_err(|damaged| {
                    build_error(format_args!("damaged Store retain object: {damaged:?}"))
                })?;
        std::fs::create_dir(&options.output)?;
        std::fs::write(options.output.join("layout.o"), support)?;
        std::fs::write(
            options.output.join("adapter.o"),
            emit_adapter(export, &options, "hirsel_store_retain_adapter", &mut glue)?,
        )?;
        for (i, bytes) in members
            .into_iter()
            .chain(
                glue.0
                    .into_values()
                    .flatten()
                    .map(|bytes| crate::store::Entry::Pending(bytes.into())),
            )
            .enumerate()
        {
            std::fs::write(options.output.join(format!("member-{i}.o")), bytes)?;
        }
        Ok(())
    }

    fn build_pack_module(
        &self,
        exports: &[crate::ExportSelection],
        options: &NativeOptions,
        meter: &mut crate::Meter,
    ) -> Result<Vec<u8>, NativeStop> {
        if exports.is_empty() {
            return Err(NativeStop::Entry(
                "build_pack_module requires at least one export".into(),
            ));
        }
        // A module's candidates form a set. Registration order belongs to the
        // bound Place, so it must not change this realization's key or bytes.
        let candidates: BTreeSet<_> = exports.iter().collect();
        if candidates.len() != exports.len() {
            return Err(NativeStop::Entry("duplicate module export".into()));
        }
        let mut decls = Vec::with_capacity(candidates.len());
        for path in candidates {
            let decl = self.pack_exports.get(path).ok_or_else(|| {
                NativeStop::Entry(format!("no closed PACK-14 export available for {path:?}"))
            })?;
            decls.push(decl);
        }
        let target = Target::from_triple(&options.target)
            .ok_or_else(|| build_error(format_args!("no target {}", options.target)))?;
        target
            .admits(crate::OutputKind::Module)
            .map_err(|reason| NativeStop::Module(reason.into()))?;
        let mut seen_instances: BTreeMap<Identity, super::link_input::Member> = BTreeMap::new();
        let mut all_revisions: BTreeMap<Identity, ContentHash> = BTreeMap::new();
        let mut all_items: BTreeSet<DefPath> = BTreeSet::new();
        let mut address_parts: Vec<ContentHash> = Vec::with_capacity(exports.len());
        let mut adapter_objects = Vec::with_capacity(decls.len());
        let mut glue = super::glue::Transient::default();
        let mut binding = None;
        for decl in &decls {
            let deps = activation::dependencies(self, decl, options, target)?;
            address_parts.extend(deps.addresses);
            all_revisions.extend(deps.revisions);
            all_items.extend(deps.items);
            binding = binding.or(deps.binding);
            let objects = deps.objects;
            let definitions = super::glue::collect(&objects);
            for (key, obj) in definitions {
                if let std::collections::btree_map::Entry::Vacant(slot) = glue.0.entry(key) {
                    let bytes = obj
                        .store
                        .as_ref()
                        .unwrap()
                        .get_blob(obj.bare())?
                        .ok_or_else(|| build_error(format!("damaged cleanup definition {key}")))?;
                    slot.insert(Some(bytes.to_vec()));
                }
            }
            let mut counters = crate::reach::ReachCounters::default();
            let refs: Vec<_> = objects.iter().collect();
            let members = match super::link_input::object_members(&refs, &mut counters)? {
                Ok(m) => m,
                Err(refused) => {
                    return Err(NativeStop::Link(format!(
                        "damaged object during pack module build: {refused:?}"
                    )));
                }
            };
            for (object, bytes) in objects.into_iter().zip(members) {
                seen_instances.entry(object.instance).or_insert(bytes);
            }
            adapter_objects.push(emit_export_adapter(decl, options, &mut glue)?);
        }
        adapter_objects.extend(glue.0.into_values().flatten());
        let item_refs: Vec<&DefPath> = all_items.iter().collect();
        let rows = self.link_rows(None, &[], &item_refs, false)?;
        let sources = self.source_map(&rows)?;
        let revisions: Vec<_> = all_revisions
            .into_iter()
            .map(|(id, hash)| (hirsel_core_ir::revision_symbol(id.digest()), hash.0))
            .collect();
        let support =
            crate::native_entry::emit_module_support_with_sites(target, &sources, &[], &revisions)
                .map_err(build_error)?;
        meter.finish("module/codegen");
        let coreir = ContentHash::of_parts(
            "hirsel.pack-module-coreir.v1",
            address_parts.iter().map(|h| h.0.as_slice()),
        );
        let header = hirsel_mod::Header {
            target,
            backend: match options.backend {
                super::Backend::Cranelift => hirsel_mod::Backend::Cranelift,
                super::Backend::Llvm => hirsel_mod::Backend::Llvm,
            },
            policy: u64::from(options.recording),
            abi: hirsel_mod::abi(),
            compiler: options.compiler.0,
            coreir,
            text_align: 64,
            data_align: 64,
            density: options.backend.density(),
        };
        let mut inputs: Vec<&[u8]> = vec![&support];
        inputs.extend(baseline_fma(target));
        inputs.extend(adapter_objects.iter().map(|b| b.as_slice()));
        inputs.extend(seen_instances.values().map(AsRef::as_ref));
        let roots: Vec<_> = decls.iter().map(|decl| decl.link_root()).collect();
        let site_bytes =
            crate::native_entry::encode_module_sources(&sources).map_err(build_error)?;
        let image =
            link::link(header, &inputs, &roots, site_bytes, binding).map_err(NativeStop::Module)?;
        let bytes = image.encode();
        hirsel_mod::Module::parse(&bytes)
            .map_err(|e| build_error(format_args!("the linked image is {e:?}")))?;
        meter.finish("module/encode");
        Ok(bytes)
    }
}
