//! Link a Runner Place from the activation and factory projection of an admitted Serve.
use super::*;
use crate::code_admission::limits::local_admission_limits;
use crate::native::module::{activation, baseline_fma};
use hirsel_mod::EntryRole;
use hirsel_native_link::module_link;

impl CheckProduct {
    pub fn has_placement(&self) -> bool {
        self.serving_selection.is_some()
    }
}
impl Publication {
    pub fn assemble_place(
        self,
        store: &CodeStore,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
    ) -> Result<BuildProduct, NativeStop> {
        let root = self.root();
        drop(self);
        let verified = admit_local(store, root, &local_admission_limits(), &NativeSemantics)?;
        verified.assemble_place_image(options, counters)
    }
}

impl VerifiedRelease {
    pub fn serving_recipe(&self) -> Result<Option<hirsel_mod::ServingRecipe>, AdmissionError> {
        let main = self.recipe().serve().expect("admitted Serve");
        let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
            return Ok(None);
        };
        let (body, _) = self.serve_body();
        let descriptors = crate::placement::from_root(
            &body.module,
            FuncId(0),
            |p| self.recipe().toolchain.binary_search(p).is_ok(),
            &Debit::unlimited(),
        )?
        .expect("verified Place");
        let pin =
            |descriptor: &crate::placement::Descriptor<'_>, address| hirsel_mod::PinnedDescriptor {
                identity: descriptor.name.to_vec(),
                revision: hirsel_core_ir::code_revision(address),
            };
        Ok(Some(hirsel_mod::ServingRecipe {
            root: self.root(),
            registration: pin(&descriptors[0], placement.registration.address),
            schema: pin(&descriptors[1], placement.schema.address)
                .descriptor()
                .schema_fingerprint()
                .expect("pinned revision"),
            factory: pin(&descriptors[2], placement.factory.address),
        }))
    }

    /// The launcher and public module builder accept the same verified release.
    pub fn assemble_place_image(
        mut self,
        options: &NativeOptions,
        mut counters: crate::reach::ReachCounters,
    ) -> Result<BuildProduct, NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
            return Err(NativeStop::Entry(
                "module requires a Place(binding) Serve".into(),
            ));
        };
        let placement = placement.clone();
        let recipe = self.serving_recipe()?.expect("admitted Place");
        let (_, annex) = self.serve_body();
        let schema = Some(recipe.schema);
        let parameters = annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?;
        let (mut options, decl) = launch_options(self.recipe(), parameters, None, options)?;
        options.output_kind = OutputKind::Module;
        let export = self
            .place_image(|b| b.module)
            .expect("verified Place projection");
        let mut publication = Publication::from_export(self, export);
        let target = hirsel_core_layout::Target::from_triple(&options.target)
            .ok_or_else(|| NativeStop::Entry("unknown module target".into()))?;
        let bindings = bind_annexes(
            &mut publication.units,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            None,
        )?;
        let mut table = module_link::Binding {
            schema,
            ..Default::default()
        };
        let mut objects = Vec::with_capacity(publication.units.len());
        let mut glue = super::super::glue::Transient::default();
        for (identity, unit) in &publication.units {
            let module = unit.module();
            activation::collect_bindings(module, &mut table)?;
            let object = super::super::emit_unit(
                module,
                || module.link_symbols(),
                &options,
                unit.code.body.hash,
                identity,
                &mut glue,
            )
            .map_err(|message| NativeStop::Emit {
                definition: identity.definition.clone(),
                message,
            })?;
            objects.push(object.bytes);
        }
        let entry = &placement.factory.identity;
        let factory_unit = &publication.units[entry];
        let declaration = factory_unit
            .annex
            .3
            .as_ref()
            .expect("admitted factory declaration");
        let factory = factory_unit.module();
        let (abi, cleanup) =
            super::super::bound_entry_abi(&decl, &entry.definition, factory, FuncId(0))
                .map_err(NativeStop::Entry)?;
        if !decl.exit || cleanup.is_some() {
            return Err(NativeStop::Entry(
                "serving factory must return Result[(), Exit]".into(),
            ));
        }
        let plan = crate::native_entry::Plan::new(
            entry.symbol(),
            entry.definition.to_string(),
            &abi,
            None,
            false,
            &options,
        )?;
        let error = |msg: String| NativeStop::Link(format!("Place module: {msg}"));
        let wrapper = plan
            .emit_serving_factory(target)
            .map_err(|e| error(e.to_string()))?;
        let revisions = publication
            .addresses
            .iter()
            .map(|(id, address)| {
                (
                    hirsel_core_ir::revision_symbol(id.digest()),
                    hirsel_core_ir::code_revision(*address).0,
                )
            })
            .collect::<Vec<_>>();
        let support = crate::native_entry::emit_module_support_with_sites(
            target,
            &bindings.sources,
            &[],
            &revisions,
        )
        .map_err(|e| error(e.to_string()))?;
        let sites = crate::native_entry::encode_module_sources(&bindings.sources)
            .map_err(|e| error(e.to_string()))?;
        let server_adapter =
            publication.units[&crate::program_exports::adapter_identity(entry)].module();
        let server_descriptor =
            server_adapter.descriptor_symbol(FuncId(0), &server_adapter.link_symbols()[0]);
        let binder = publication.units[&placement.activation.identity].module();
        let registration = crate::placement::activation_registration(
            binder,
            |p| publication.recipe.toolchain.binary_search(p).is_ok(),
            &Debit::unlimited(),
        )
        .map_err(AdmissionError::from)?
        .expect("verified activation");
        let symbols = binder.link_symbols();
        let descriptor = binder.descriptor_symbol(
            registration.function,
            &symbols[registration.function.index()],
        );
        let roots = [
            module_link::Root {
                role: EntryRole::Activation,
                identity: Some(placement.registration.identity.digest()),
                symbol: &symbols[0],
                descriptor: Some(&descriptor),
                signature: normal::signature(binder, registration.function),
                waits: false,
            },
            module_link::Root {
                role: EntryRole::ServingFactory,
                identity: Some(entry.digest()),
                symbol: hirsel_mod::SERVING_FACTORY,
                descriptor: Some(&server_descriptor),
                signature: declaration.adapter,
                waits: declaration.waits,
            },
        ];
        let header = hirsel_mod::Header {
            target,
            backend: match options.backend {
                Backend::Cranelift => hirsel_mod::Backend::Cranelift,
                Backend::Llvm => hirsel_mod::Backend::Llvm,
            },
            policy: u64::from(options.recording),
            abi: hirsel_mod::abi(),
            compiler: options.compiler.0,
            coreir: publication.root,
            text_align: 64,
            data_align: 64,
        };
        let mut inputs = vec![support.as_slice(), wrapper.as_slice()];
        inputs.extend(baseline_fma(target));
        inputs.extend(objects.iter().map(Vec::as_slice));
        inputs.extend(glue.0.values().filter_map(Option::as_deref));
        let image = module_link::link(header, &inputs, &roots, sites, Some(table))
            .map_err(NativeStop::Module)?
            .encode();
        let module = hirsel_mod::Module::parse(&image).map_err(|e| error(format!("{e:?}")))?;
        let summary = crate::native::placement::ModulePlacement::place(&module, &placement);
        let identity = hirsel_mod::digest(&image);
        counters.source_map_rebased = u64::from(bindings.rebased);
        let product = BuildProduct {
            private_variants: 0,
            executable: options.output.clone(),
            identity,
            address: placement.activation.address,
            recipe: Some(publication.root),
            assembly: None,
            placement: Some(summary),
            revision: hirsel_core_ir::code_revision(placement.activation.address),
            compiled: objects.len(),
            linked: true,
            observation_mode: false,
            debug_lines: options.debug_lines,
            reach: counters,
            coverage: None,
        };
        match std::fs::write(&options.output, &image) {
            Ok(()) => Ok(product),
            Err(error) => Err(NativeStop::Output {
                product: Box::new(product),
                error,
            }),
        }
    }
}
