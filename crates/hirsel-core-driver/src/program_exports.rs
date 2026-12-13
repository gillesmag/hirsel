//! The selected package's typed release exports.
use crate::{CheckProduct, ContentHash, DefPath, ExportSelection, NativeStop, Reachable};
use hirsel_core_front::{Emitter, Program, TyKind};
use hirsel_core_resolve::SourceId;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, OnceLock, Weak};

/// The two private roots of a packed serving image and their checked Store schema.
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct PlaceSelection {
    pub registration: ExportSelection,
    pub factory: ExportSelection,
    pub schema: ExportSelection,
}

pub(crate) use hirsel_core_resolve::{ProgramExport, ProgramExportRole};

pub(crate) use hirsel_code_admission::placement::adapter_identity;

/// PACK-14/15 export metadata and sealed adapter CoreIR for a closed top-level function.
#[derive(Clone)]
pub struct PackExportDecl {
    pub path: DefPath,
    pub(crate) adapter: hirsel_core_ir::FuncId,
    pub(crate) root: hirsel_core_ir::FuncId,
    pub adapter_symbol: String,
    pub entry_identity: ContentHash,
    pub descriptor_symbol: Option<String>,
    pub signature: ContentHash,
    /// The closed spelling of a callable export's type.
    pub spelling: Option<String>,
    pub waits: bool,
    pub module: Arc<hirsel_core_ir::Module>,
    normal: Arc<OnceLock<(Weak<hirsel_core_ir::Module>, ContentHash)>>,
    pub(crate) activation: Option<hirsel_core_front::PackActivation>,
}

impl PackExportDecl {
    pub(crate) fn adapter_hash(&self) -> ContentHash {
        // Sealed modules are shared across checks. The weak reference also
        // distinguishes a replacement of the public module on a clone.
        let encode = || hirsel_core_ir::normal::encode(&self.module, self.adapter).hash();
        let (module, hash) = self
            .normal
            .get_or_init(|| (Arc::downgrade(&self.module), encode()));
        if module.as_ptr() == Arc::as_ptr(&self.module) {
            *hash
        } else {
            encode()
        }
    }

    pub fn is_callable(&self) -> bool {
        self.activation.is_none()
    }
}

/// Generated adapters depend on declarations and the selected roots. Placement
/// comes from the checked Serve body, so recover it on every request.
pub(crate) struct Adapters {
    key: ContentHash,
    pack: BTreeMap<ExportSelection, PackExportDecl>,
    replay: BTreeMap<DefPath, PackExportDecl>,
    schema: Option<(hirsel_core_materialize::Child, Vec<u8>)>,
    declarations: BTreeMap<DefPath, hirsel_core_ir::normal::ExportDeclaration>,
}

fn bind_entries(
    result: &mut CheckProduct,
    p: &mut Program,
    entry: Option<&DefPath>,
    exports: Option<&BTreeMap<String, ProgramExport>>,
    pack: &[ExportSelection],
    selection: Option<&PlaceSelection>,
) -> io::Result<()> {
    for f in p.fns.base_len()..p.fns.len() {
        bind(result, p, f, entry, exports, pack, None);
    }
    if let Some(place) = selection {
        let invalid = || {
            io::Error::other("Serve registration, schema and factory do not form a typed placement")
        };
        let roots = [place.registration.clone(), place.factory.clone()];
        for root in &roots {
            let f = p.function_id(&root.definition).ok_or_else(invalid)?;
            bind(
                result,
                p,
                f,
                entry,
                exports,
                &roots,
                Some(&place.registration),
            );
        }
        let main = entry
            .and_then(|path| p.function(path))
            .ok_or_else(invalid)?;
        let factory = p.function(&place.factory.definition).ok_or_else(invalid)?;
        let declaration = result
            .pack_exports
            .get(&place.factory)
            .ok_or_else(invalid)?;
        if main.path.0.package != factory.path.0.package
            || main.callable != factory.callable
            || !factory.generics.is_empty()
            || !place.factory.arguments.is_empty()
            || !place.factory.dictionaries.is_empty()
            || declaration.activation.is_some()
            || result
                .pack_exports
                .get(&place.registration)
                .and_then(|d| d.activation)
                .is_none()
        {
            return Err(invalid());
        }
        result.export_declarations.insert(
            factory.path.clone(),
            hirsel_core_ir::normal::ExportDeclaration {
                public: factory.visibility.is_public(),
                waits: factory.waits,
                parameters: u32::try_from(factory.params.len()).map_err(|_| invalid())?,
                capability_kinds: factory.params.iter().fold(0, |mask, param| {
                    mask | crate::reachability::authority::held_capabilities(p, param.ty)
                }),
                adapter: declaration.signature,
            },
        );
        let mut emitter = Emitter::new();
        let (function, name) = emitter
            .pack_schema(p, &place.registration, &place.schema)
            .ok_or_else(invalid)?;
        emitter.seal();
        let mut rows = hirsel_core_materialize::children_for_slots(
            &emitter.module,
            &[hirsel_core_ir::normal::Slot::External(function)],
        );
        result.pack_schema = Some((rows.pop().ok_or_else(invalid)?, name));
    }
    Ok(())
}

fn placement(product: &CheckProduct, entry: &DefPath) -> io::Result<Option<PlaceSelection>> {
    let Some(definition) = product.definitions.get(entry) else {
        return Ok(None);
    };
    let Some(root) = definition.check.function else {
        return Ok(None);
    };
    let module = definition.ir()?;
    let descriptors = crate::placement::from_root(
        module,
        root,
        |p| product.index.supplied_by_toolchain(p),
        &crate::code_admission::limits::local_budget().debit(),
    )
    .map_err(|reason| io::Error::other(format!("Serve placement: {reason:?}")))?;
    let Some([registration, schema, factory]) = descriptors else {
        return Ok(None);
    };
    let named = |descriptor: crate::placement::Descriptor<'_>| {
        ExportSelection::from_descriptor(descriptor.name)
            .filter(|selection| {
                module.instances[module.functions[descriptor.source.index()].instance.index()]
                    .definition
                    == selection.definition
            })
            .ok_or_else(|| io::Error::other("Serve descriptor differs from the checked member"))
    };
    Ok(Some(PlaceSelection {
        registration: named(registration)?,
        schema: named(schema)?,
        factory: named(factory)?,
    }))
}

fn bind(
    result: &mut CheckProduct,
    p: &Program,
    f: usize,
    entry: Option<&DefPath>,
    program_exports: Option<&BTreeMap<String, ProgramExport>>,
    pack_exports: &[ExportSelection],
    registration: Option<&ExportSelection>,
) {
    let fd = &p.fns[f];
    if fd.body.is_none() || fd.is_test || fd.drop_of.is_some() || fd.clone_of.is_some() {
        return;
    }
    let program_root = entry == Some(&fd.path)
        || program_exports.as_ref().is_some_and(|rows| {
            rows.values()
                .any(|row| row.role == ProgramExportRole::Publish && row.path == fd.path)
        });
    let plain = ExportSelection::plain(fd.path.clone());
    let selected = pack_exports.iter().filter(|row| row.definition == fd.path);
    for selection in selected.chain(program_root.then_some(&plain)) {
        if result.pack_exports.contains_key(selection) {
            continue;
        }
        let mut em = Emitter::new();
        let Some(args) = em.pack_selection(p, f, selection) else {
            continue;
        };
        let activation = (pack_exports == std::slice::from_ref(selection)
            || registration == Some(selection))
        .then(|| em.emit_pack_activation(p, f, &args))
        .flatten();
        let emitted = match activation {
            Some((meta, activation)) => Some((meta, Some(activation))),
            None => em.emit_pack_export(p, f, &args).map(|meta| (meta, None)),
        };
        if let Some((meta, activation)) = emitted {
            em.seal();
            result.pack_exports.insert(
                selection.clone(),
                PackExportDecl {
                    path: fd.path.clone(),
                    adapter: meta.adapter,
                    root: meta.root,
                    adapter_symbol: meta.adapter_symbol,
                    entry_identity: meta.entry_identity,
                    descriptor_symbol: meta.descriptor_symbol,
                    signature: meta.signature,
                    spelling: meta.spelling,
                    waits: meta.waits,
                    module: Arc::new(em.module),
                    normal: Arc::default(),
                    activation,
                },
            );
        }
    }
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
    program: &mut Program<'_>,
    product: &mut CheckProduct,
    entry: Option<&DefPath>,
    pack: &[ExportSelection],
    test_sources: impl Iterator<Item = SourceId>,
    retained: Option<(ContentHash, &mut Option<Adapters>)>,
) -> io::Result<()> {
    let selection = entry
        .map(|path| placement(product, path))
        .transpose()?
        .flatten();
    product.native_entry = entry.map(|e| crate::native::bind_entry(program, e, false));
    let mut fail_calls = BTreeMap::new();
    product.tripwire_inventory = Arc::new(program.tripwires(|path, calls| {
        fail_calls.insert(path.clone(), calls);
    }));
    product.fail_calls = Arc::new(fail_calls);
    product.tripwires = Arc::default();
    let mut implemented = Vec::new();
    for f in program.fns.base_len()..program.fns.len() {
        if retained.is_some() {
            implemented.push(program.fns[f].body.is_some());
        }
        if program.fns[f].is_test {
            let path = program.fns[f].path.clone();
            let (path, decl) = crate::native::bind_entry(program, &path, true);
            product.test_entries.insert(path, decl);
        }
    }
    let retained = match retained {
        Some((shape, slot)) if product.accepted() => {
            let key = crate::native::key(
                "hirsel.dev-export-adapters.v1",
                &(shape, entry, exports, pack, &selection, implemented),
            )?;
            if let Some(hit) = slot.as_ref().filter(|hit| hit.key == key) {
                product.pack_exports.clone_from(&hit.pack);
                product.replay_adapters.clone_from(&hit.replay);
                product.pack_schema.clone_from(&hit.schema);
                product.export_declarations.clone_from(&hit.declarations);
                product.serving_selection = selection;
                return Ok(());
            }
            Some((key, slot))
        }
        _ => None,
    };
    bind_entries(product, program, entry, exports, pack, selection.as_ref())?;
    product.serving_selection = selection;
    check_roles(exports, program, product, test_sources)?;
    if let Some((key, slot)) = retained {
        *slot = Some(Adapters {
            key,
            pack: product.pack_exports.clone(),
            replay: product.replay_adapters.clone(),
            schema: product.pack_schema.clone(),
            declarations: product.export_declarations.clone(),
        });
    }
    Ok(())
}

fn check_roles(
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
        let fail = |reason: &str| io::Error::other(format!("program.exports.{name}: {reason}"));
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
                let mut emitter = Emitter::new();
                let digest = emitter
                    .replay_factory_digest(program, function.callable)
                    .map_err(|reason| {
                        fail(&format!(
                            "Replay requires a closed factory signature: {reason}"
                        ))
                    })?;
                let item = program.function_id(&export.path).expect("checked factory");
                let meta = emitter
                    .emit_replay_adapter(program, item)
                    .ok_or_else(|| fail("could not bind the offline replay entry"))?;
                emitter.seal();
                product.replay_adapters.insert(
                    export.path.clone(),
                    PackExportDecl {
                        path: export.path.clone(),
                        adapter: meta.adapter,
                        root: meta.root,
                        adapter_symbol: meta.adapter_symbol,
                        entry_identity: meta.entry_identity,
                        descriptor_symbol: None,
                        signature: meta.signature,
                        spelling: None,
                        waits: true,
                        module: Arc::new(emitter.module),
                        normal: Arc::default(),
                        activation: None,
                    },
                );
                digest
            }
            ProgramExportRole::Publish => {
                if capabilities != 0 {
                    return Err(fail("Publish cannot take a capability parameter"));
                }
                product
                    .pack_exports
                    .get(&ExportSelection::plain(export.path.clone()))
                    .filter(|decl| decl.activation.is_none())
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
                // Both admitted roles exclude capability parameters above.
                capability_kinds: 0,
                adapter: digest,
            },
        );
    }
    Ok(())
}

impl CheckProduct {
    pub(crate) fn placement_adapter(
        &self,
        key: &hirsel_core_ir::Identity,
    ) -> Result<Option<&PackExportDecl>, crate::instances::InstanceStop> {
        if let Some(name) = key.definition.0.name.strip_suffix("$replay_entry") {
            let mut factory = key.definition.clone();
            factory.item_mut().name = name.to_owned();
            return Ok(self.replay_adapters.get(&factory).filter(|decl| {
                decl.module
                    .identity(decl.module.functions[decl.adapter.index()].instance)
                    == *key
            }));
        }
        let activation = key.definition.0.name.ends_with("$pack_place_bind");
        if !activation && !key.definition.0.name.ends_with("$pack_export") {
            return Ok(None);
        }
        let found = self.serving_selection.as_ref().and_then(|place| {
            let selected = if activation {
                &place.registration
            } else {
                &place.factory
            };
            let decl = self.pack_exports.get(selected)?;
            (decl
                .module
                .identity(decl.module.functions[decl.adapter.index()].instance)
                == *key)
                .then_some(decl)
        });
        if activation && found.is_none() {
            return Err(crate::instances::InstanceStop::Input {
                definition: key.definition.clone(),
                message: "Program reaches a named serving factory; use Place(binding)".into(),
            });
        }
        Ok(found)
    }
    pub(crate) fn walk_program_exports(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &crate::NativeOptions,
        mut visit: impl FnMut(&str, &ProgramExport, &Reachable<'_>) -> Result<(), NativeStop>,
    ) -> Result<(), NativeStop> {
        let instances = reached.require()?;
        let selected_entry = self
            .native_entry
            .as_ref()
            .is_some_and(|(path, _)| path == entry);
        if !options.child_calls.is_empty() && !(selected_entry && self.serving_selection.is_some())
        {
            return Err(NativeStop::Entry(
                "ChildCall requires a serving Place".into(),
            ));
        }
        if !selected_entry {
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
        let may_replay = self.reaches_place(instances.iter());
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

pub(crate) fn store_retain_layout(
    export: &PackExportDecl,
    root_limit: u64,
) -> Option<crate::store_retain::layout::Layout> {
    use hirsel_core_ir::{Loan, Param, PlaceTy, Scalar, Ty};
    use hirsel_core_layout::{Cleanup, Encoding, FieldTy, Fixed, Layout, RecipeRow, TypeRef};

    fn fixed(layouts: &[RecipeRow], row: TypeRef) -> Option<&Fixed> {
        match &layouts.get(row.index())?.layout {
            Layout::Fixed(layout) => Some(layout),
            Layout::Compact(_) => None,
        }
    }

    fn record<'a>(
        module: &'a hirsel_core_ir::Module,
        layouts: &'a [RecipeRow],
        row: TypeRef,
        names: &[&str],
    ) -> Option<(&'a [hirsel_core_layout::Field], &'a [u64])> {
        let fields = module.types[row.index()].fields(None)?;
        let [offsets] = fixed(layouts, row)?.offsets.as_slice() else {
            return None;
        };
        fields
            .iter()
            .map(|field| field.name.as_str())
            .eq(names.iter().copied())
            .then_some((fields, offsets.as_slice()))
    }

    fn key(
        module: &hirsel_core_ir::Module,
        layouts: &[RecipeRow],
        field: &FieldTy,
    ) -> Option<(u64, u64)> {
        let FieldTy::Inline(row) = field else {
            return None;
        };
        let (fields, offsets) = record(module, layouts, *row, &["kind", "digest"])?;
        let [kind, digest] = offsets else { return None };
        (fields[0].ty == FieldTy::Scalar(Scalar::U8) && bytes(&fields[1].ty))
            .then_some((*kind, *digest))
    }

    fn bytes(ty: &FieldTy) -> bool {
        matches!(ty, FieldTy::Seq(elem) if **elem == FieldTy::Scalar(Scalar::U8))
    }

    let module = &export.module;
    let adapter = module
        .functions
        .iter()
        .find(|function| function.pack_export)?;
    let signature = &module.signatures[adapter.signature.index()];
    let word = Param::Value(Ty::Scalar(Scalar::U64));
    let [
        dir,
        clock,
        random,
        tasks,
        room,
        Param::Value(Ty::Scalar(Scalar::Bool)),
        Param::Address {
            place: PlaceTy::Declared(argument),
            loan: Loan::View,
        },
    ] = signature.params.as_slice()
    else {
        return None;
    };
    if !export.waits
        || [dir, clock, random, tasks, room]
            .into_iter()
            .any(|p| *p != word)
        || !signature.anchors.is_empty()
        || !signature.results.is_empty()
        || signature.never
    {
        return None;
    }
    let layouts = hirsel_core_layout::compute(&module.types).ok()?;
    let argument = TypeRef(argument.0);
    let argument_layout = fixed(&layouts, argument)?;
    let (fields, offsets) = record(module, &layouts, argument, &["root", "members"])?;
    let [root, members] = offsets else {
        return None;
    };
    let (root_kind, root_digest) = key(module, &layouts, &fields[0].ty)?;
    let FieldTy::Seq(elem) = &fields[1].ty else {
        return None;
    };
    let FieldTy::Inline(member) = **elem else {
        return None;
    };
    let (parts, offsets) = record(module, &layouts, member, &["key", "canonical"])?;
    let [key_offset, member_bytes] = offsets else {
        return None;
    };
    let (member_kind, member_digest) = key(module, &layouts, &parts[0].ty)?;
    if !bytes(&parts[1].ty) {
        return None;
    }
    let (member_stride, member_align, member_logical) =
        hirsel_core_layout::field_size(&module.types, &layouts, elem);
    let member_native_kind =
        match hirsel_core_layout::cleanup_class(&module.types, &layouts, &fields[1].ty)? {
            Cleanup::Terminal => hirsel_core_layout::abi_layout::NATIVE_PLAIN,
            Cleanup::Dynamic => hirsel_core_layout::abi_layout::NATIVE_GRAPH,
            _ => return None,
        };

    let result = TypeRef(signature.dest?.0);
    let result_layout = fixed(&layouts, result)?;
    let tag = result_layout.tag?;
    if tag.width != 1 || tag.encoding != Encoding::Direct || !layouts[result.index()].plain {
        return None;
    }
    let [ok, error] = result_layout.offsets.as_slice() else {
        return None;
    };
    let ([hold_offset], [error_offset]) = (ok.as_slice(), error.as_slice()) else {
        return None;
    };
    let [payload] = module.types[result.index()].fields(Some(0))? else {
        return None;
    };
    let [problem] = module.types[result.index()].fields(Some(1))? else {
        return None;
    };
    let FieldTy::Inline(hold) = payload.ty else {
        return None;
    };
    if problem.ty != FieldTy::Scalar(Scalar::U8) {
        return None;
    }
    let (hold_fields, hold_offsets) = record(module, &layouts, hold, &["store", "version"])?;
    let [store_offset, version] = hold_offsets else {
        return None;
    };
    let FieldTy::Inline(store_id) = hold_fields[0].ty else {
        return None;
    };
    let (id_fields, id_offsets) = record(module, &layouts, store_id, &["hi", "lo"])?;
    let [hi, lo] = id_offsets else { return None };
    if id_fields
        .iter()
        .chain([&hold_fields[1]])
        .any(|f| f.ty != FieldTy::Scalar(Scalar::U64))
    {
        return None;
    }
    Some(crate::store_retain::layout::Layout {
        root_limit,
        argument_size: argument_layout.size,
        argument_align: argument_layout.align,
        argument_charge: hirsel_core_layout::charge::round8(
            layouts[argument.index()].logical_size?,
        )?,
        root_kind: *root + root_kind,
        root_digest: *root + root_digest,
        members: *members,
        member_stride,
        member_align,
        member_logical,
        member_native_kind: u64::from(member_native_kind),
        member_kind: key_offset + member_kind,
        member_digest: key_offset + member_digest,
        member_bytes: *member_bytes,
        result_size: result_layout.size,
        result_align: result_layout.align,
        result_charge: hirsel_core_layout::charge::round8(layouts[result.index()].logical_size?)?,
        result_tag: tag.offset,
        result_error: *error_offset,
        result_hi: hold_offset + store_offset + hi,
        result_lo: hold_offset + store_offset + lo,
        result_version: hold_offset + version,
    })
}
