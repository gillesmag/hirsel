//! Admission and compilation of closed compute exports.
use crate::prelude::*;
use crate::{CheckProduct, CheckRequest, ContentHash, DefPath, Driver, Meter};
use hirsel_core_front::Program;
use hirsel_core_ids::PackageId;
use hirsel_core_ir::{Identity, release_recipe::GrantBinding};
use hirsel_core_layout::BuildTarget;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

mod calls;
use crate::codec_schema as schema;
mod signature;
mod walk;

pub use hirsel_compute::{
    ComputeDescriptor, ComputeExport, ComputeIndirect, ComputeKit, ComputeProfile, EngineDepth,
    ModuleBuild, ModuleLink, ObjectCache, Observe, RetainedSymbol, Role, has_f,
};
use hirsel_compute::{Units, descriptor, frame, operations};

const LINK_TOOLS: hirsel_compute::LinkTools = hirsel_compute::LinkTools {
    linker: crate::tool_inputs::INSTALLED_LINKER,
    command: |path| crate::tool_inputs::tool_command(path),
    failure: |path, output| {
        crate::tool_inputs::tool_failure(path.display(), path.as_os_str(), output)
    },
    llvm_library: crate::tool_inputs::llvm_library,
};

/// Build with the driver's current job and memory budget.
pub fn module_build(compiler: ContentHash) -> ModuleBuild<'static> {
    ModuleBuild::new(
        compiler,
        crate::native::release::compute_partition_workers(),
    )
}

/// Link a closed module behind the word boundary, using the driver's tools.
pub fn link_module(
    module: &hirsel_core_ir::Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    build: &ModuleBuild<'_>,
) -> io::Result<ModuleLink> {
    hirsel_compute::link_module(module, exports, kit, profile, build, &LINK_TOOLS)
}

pub(super) struct Selection<'a> {
    roots: &'a [DefPath],
    package: &'a PackageId,
    descriptor: Option<(ComputeDescriptor, bool)>,
    target: BuildTarget,
    allow_packet_grants: bool,
    units: Option<&'a mut Units>,
    adapters: Option<&'a BTreeMap<DefPath, Identity>>,
    state: Option<&'a DefPath>,
}

impl crate::checked::ProductProof for Selection<'_> {
    fn prove(
        &mut self,
        program: &Program<'_>,
        product: &CheckProduct,
        tests: &BTreeSet<hirsel_core_resolve::SourceId>,
    ) -> io::Result<()> {
        self.check(program, product, tests)
    }
}

pub trait ComputeDriver {
    /// Prove the selected product against current checked bodies, including on a cache hit.
    fn check_compute(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        cached: Option<&ComputeDescriptor>,
        meter: &mut Meter,
    ) -> io::Result<ComputeDescriptor>;

    /// The words boundary for in-process qualification of a freestanding
    /// product: each entry takes its argument words as its wire input and
    /// returns its result words. The public build and SDK target tables are
    /// independent of this entry.
    fn compile_compute(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        kit: &ComputeKit,
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)>;

    /// The closed module a words-boundary compute build of `roots` lowers,
    /// before any engine sees it. For the gate harnesses only.
    fn compute_module(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, hirsel_core_ir::Module)>;

    /// Link the checked entry set behind the compute ABI v2 call boundary.
    /// `state` names the type an open leaves in the instance.
    fn compile_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: u32,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)>;

    /// Link the framed product and record the symbols retained by the final linker.
    fn measure_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: u32,
        meter: &mut Meter,
    ) -> io::Result<(Vec<u8>, Vec<RetainedSymbol>)>;

    /// Build the same framed exports for the native executable runner, returning
    /// its linked source map for cause-site comparison.
    fn compile_compute_native(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        exports: &[ComputeExport],
        state: Option<&DefPath>,
        options: &crate::native::NativeOptions,
        meter: &mut Meter,
    ) -> Result<(crate::BuildProduct, hirsel_core_ir::source::SourceMap), crate::NativeStop>;
}

pub(crate) trait ComputeSteps {
    fn compute_frames(
        &mut self,
        request: &mut CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        meter: &mut Meter,
    ) -> io::Result<BTreeMap<DefPath, Identity>>;

    fn compile_compute_boundary(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: Option<u32>,
        symbols: Option<&mut Vec<RetainedSymbol>>,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)>;

    fn compute_selection(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        cached: Option<&ComputeDescriptor>,
        meter: &mut Meter,
        target: BuildTarget,
        allow_packet_grants: bool,
        units: Option<&mut Units>,
        adapters: Option<&BTreeMap<DefPath, Identity>>,
    ) -> io::Result<(ComputeDescriptor, bool)>;
}

impl ComputeDriver for Driver {
    fn check_compute(
        &mut self,
        mut request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        cached: Option<&ComputeDescriptor>,
        meter: &mut Meter,
    ) -> io::Result<ComputeDescriptor> {
        let adapters = self.compute_frames(&mut request, package, roots, state, grants, meter)?;
        self.compute_selection(
            request,
            package,
            roots,
            state,
            grants,
            cached,
            meter,
            BuildTarget::Wasm32,
            true,
            None,
            Some(&adapters),
        )
        .map(|(descriptor, _)| descriptor)
    }

    fn compile_compute(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        kit: &ComputeKit,
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)> {
        self.compile_compute_boundary(
            request,
            package,
            roots,
            None,
            kit,
            profile,
            hirsel_core_ids::CodegenProfile::Speed,
            None,
            None,
            meter,
        )
    }

    #[doc(hidden)]
    fn compute_module(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, hirsel_core_ir::Module)> {
        profile.admit(None)?;
        let mut units = Units::default();
        let (descriptor, _) = self.compute_selection(
            request,
            package,
            roots,
            None,
            &[],
            None,
            meter,
            BuildTarget::Wasm32,
            false,
            Some(&mut units),
            Some(&BTreeMap::new()),
        )?;
        let exports: Vec<_> = descriptor
            .exports
            .iter()
            .map(|e| Identity::plain(e.definition.clone()))
            .collect();
        let module = units.join(&exports)?;
        Ok((descriptor, module))
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: u32,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)> {
        self.compile_compute_boundary(
            request,
            package,
            roots,
            state,
            kit,
            profile,
            goal,
            Some(input_bytes),
            None,
            meter,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: u32,
        meter: &mut Meter,
    ) -> io::Result<(Vec<u8>, Vec<RetainedSymbol>)> {
        let mut symbols = Vec::new();
        let (_, wasm) = self.compile_compute_boundary(
            request,
            package,
            roots,
            state,
            kit,
            profile,
            goal,
            Some(input_bytes),
            Some(&mut symbols),
            meter,
        )?;
        Ok((wasm, symbols))
    }

    fn compile_compute_native(
        &mut self,
        mut request: CheckRequest,
        package: &PackageId,
        exports: &[ComputeExport],
        state: Option<&DefPath>,
        options: &crate::native::NativeOptions,
        meter: &mut Meter,
    ) -> Result<(crate::BuildProduct, hirsel_core_ir::source::SourceMap), crate::NativeStop> {
        if exports.iter().any(|export| export.packet_grants) {
            return Err(crate::NativeStop::Entry(
                "compute parity does not supply browser traffic grants".into(),
            ));
        }
        let adapters = frame::install(&mut request.inputs, package, exports, state, true);
        let roots: Vec<_> = exports.iter().map(|e| e.definition.clone()).collect();
        let target = hirsel_core_layout::Target::from_triple(&options.target).ok_or_else(|| {
            crate::NativeStop::Entry(format!(
                "unsupported native compute target {}",
                options.target
            ))
        })?;
        self.compute_selection(
            request.clone(),
            package,
            &roots,
            state,
            &[],
            None,
            meter,
            BuildTarget::Native(target),
            false,
            None,
            Some(&adapters),
        )?;
        let mut entry = adapters[&roots[0]].definition.clone();
        entry.item_mut().name = "main".into();
        request.entry = Some(entry.clone());
        let checked = self.check(request, meter)?;
        checked.build_with_sources(&entry, options)
    }
}

impl ComputeSteps for Driver {
    fn compute_frames(
        &mut self,
        request: &mut CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        meter: &mut Meter,
    ) -> io::Result<BTreeMap<DefPath, Identity>> {
        request.capture_sources()?;
        let (source, _) = self.compute_selection(
            request.clone(),
            package,
            roots,
            state,
            grants,
            None,
            meter,
            BuildTarget::Wasm32,
            true,
            None,
            None,
        )?;
        Ok(frame::install(
            &mut request.inputs,
            package,
            &source.exports,
            state,
            false,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_compute_boundary(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
        goal: hirsel_core_ids::CodegenProfile,
        input_bytes: Option<u32>,
        symbols: Option<&mut Vec<RetainedSymbol>>,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)> {
        profile.admit(input_bytes)?;
        let mut request = request;
        let store = request.store.clone();
        let adapters = if input_bytes.is_some() {
            self.compute_frames(&mut request, package, roots, state, &[], meter)?
        } else {
            BTreeMap::new()
        };
        let mut units = Units::default();
        let (descriptor, map_key) = self.compute_selection(
            request,
            package,
            roots,
            state,
            &[],
            None,
            meter,
            BuildTarget::Wasm32,
            input_bytes.is_some(),
            Some(&mut units),
            Some(&adapters),
        )?;
        let exports = descriptor
            .exports
            .iter()
            .map(|export| {
                adapters
                    .get(&export.definition)
                    .cloned()
                    .unwrap_or_else(|| Identity::plain(export.definition.clone()))
            })
            .collect::<Vec<_>>();
        let public: Vec<_> = descriptor
            .exports
            .iter()
            .map(|e| Identity::plain(e.definition.clone()))
            .collect();
        let revisions = units.revisions(&public)?;
        let module = units.join(&exports)?;
        let Some(input_bytes) = input_bytes else {
            let build = module_build(self.compiler.0);
            let words = hirsel_llvm_lazy::core::compute::Boundary::Words;
            let linked = hirsel_compute::link(
                &module,
                &exports,
                kit,
                profile,
                words,
                &revisions,
                &build,
                None,
                &LINK_TOOLS,
            )?;
            return Ok((descriptor, linked.wasm));
        };
        let roles: Vec<u8> = descriptor
            .exports
            .iter()
            .map(ComputeExport::runtime_role)
            .collect();
        let packet_grants = descriptor.packet_grants();
        let boundary = hirsel_llvm_lazy::core::compute::Boundary::Frame {
            input_bytes,
            roles: &roles,
            map_key,
            packet_fixture: packet_grants,
        };
        let identities: Vec<_> = exports.iter().map(frame::metadata).collect();
        let fingerprints = descriptor::fingerprints(&units, &identities, &revisions)?;
        let section = descriptor::section(
            &descriptor,
            &module,
            &revisions,
            profile,
            input_bytes,
            fingerprints,
            map_key,
        )?;
        let pipeline = hirsel_llvm_lazy::core::compute::Pipeline::for_goal(goal)?;
        let key = hirsel_core_ids::encoding::key(
            "hirsel.compute.product.v4",
            &(
                &descriptor,
                profile,
                (input_bytes, &roles, map_key, packet_grants),
                kit.identity(
                    LINK_TOOLS.linker,
                    hirsel_host_tools::INSTALLED_LINKER_LIBRARY,
                    |path| crate::tool_inputs::recipe_file(path).map(|file| file.content),
                )?,
                hirsel_compute::LINK_PROFILE,
                pipeline.identity(),
                (self.compiler.0, crate::tool_inputs::llvm_library()?),
                &section,
            ),
        )?;
        let store = crate::Store::cas(&store)?;
        if symbols.is_none()
            && let Some(wasm) = store.get(key)?
        {
            hirsel_compute::validate_abi(&wasm, profile.memory_pages, packet_grants)?;
            hirsel_core_contained::compile::compute_descriptor(&wasm).map_err(io::Error::other)?;
            if !wasm.ends_with(&section) {
                return Err(io::Error::other(
                    "cached compute descriptor differs from checked product",
                ));
            }
            return Ok((descriptor, wasm));
        }
        let build = ModuleBuild {
            pipeline,
            cache: Some(ObjectCache::Store(&store)),
            ..module_build(self.compiler.0)
        };
        let mut wasm = hirsel_compute::link(
            &module,
            &exports,
            kit,
            profile,
            boundary,
            &revisions,
            &build,
            symbols,
            &LINK_TOOLS,
        )?
        .wasm;
        wasm.extend(section);
        store.put_keyed(key, &wasm)?;
        Ok((descriptor, wasm))
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_selection(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        cached: Option<&ComputeDescriptor>,
        meter: &mut Meter,
        target: BuildTarget,
        allow_packet_grants: bool,
        units: Option<&mut Units>,
        adapters: Option<&BTreeMap<DefPath, Identity>>,
    ) -> io::Result<(ComputeDescriptor, bool)> {
        let Some(first) = roots.first() else {
            return Err(io::Error::other("compute requires an explicit export"));
        };
        if !grants.is_empty() {
            return Err(io::Error::other(format!(
                "{first}: compute forbids launch grants"
            )));
        }
        let mut selection = Selection {
            roots,
            package,
            descriptor: None,
            target,
            allow_packet_grants,
            units,
            adapters,
            state,
        };
        let product = hirsel_core_ids::published::catch_io(|| {
            self.check_inner::<false>(
                request,
                meter,
                None,
                crate::AuthorityReport::None,
                &[],
                Some(&mut selection),
                crate::checked::CheckReuse::Ordinary,
            )?
            .product()
        })?;
        if let Some(d) = product.diagnostics.first() {
            return Err(io::Error::other(product.render_refusal(d)?));
        }
        if let Some(r) = product.resources.first() {
            return Err(io::Error::other(format!("{first}: {}", r.message)));
        }
        if !product.incomplete.is_empty() {
            return Err(io::Error::other(format!(
                "{first}: incomplete package check: {:?}",
                product.incomplete
            )));
        }
        let (descriptor, map_key) = selection.descriptor.ok_or_else(|| {
            io::Error::other(format!("{first}: compute declarations unavailable"))
        })?;
        if cached.is_some_and(|prior| prior != &descriptor) {
            return Err(io::Error::other(format!(
                "{first}: stale compute descriptor"
            )));
        }
        Ok((descriptor, map_key))
    }
}

impl Selection<'_> {
    fn check(
        &mut self,
        program: &Program<'_>,
        product: &CheckProduct,
        tests: &BTreeSet<hirsel_core_resolve::SourceId>,
    ) -> io::Result<()> {
        let mut exports = BTreeMap::new();
        let mut proof = walk::Proof::new(program, product, self.target, self.units.as_deref_mut());
        let mut state = self
            .state
            .map(|path| signature::State::new(program, self.package, path))
            .transpose()?;
        for path in self.roots {
            if &path.0.package != self.package {
                return Err(io::Error::other(format!(
                    "{path}: export is outside the selected package"
                )));
            }
            let public = program.index.definitions().any(|(id, def)| {
                def.visibility.is_public()
                    && !def.site.source.is_some_and(|s| tests.contains(&s))
                    && program.index.definition_path(id) == *path
            });
            if !public {
                return Err(io::Error::other(format!(
                    "{path}: compute requires a public function"
                )));
            }
            if exports.contains_key(path) {
                let identity = path.definition_identity();
                return Err(io::Error::other(
                    hirsel_sdk::duplicate_stub_name(identity.as_bytes(), identity.as_bytes())
                        .to_string(),
                ));
            }
            let export = signature::export(
                program,
                path,
                state.as_mut(),
                self.allow_packet_grants,
                &mut proof.resolver,
            )?;
            exports.insert(path.clone(), export);
        }
        if let Some(state) = &state {
            state.finish(program)?;
        }
        proof.packet_grants = exports.values().any(|export| export.packet_grants);
        if let Some(adapters) = self.adapters {
            for (path, export) in &exports {
                proof.export(export, adapters.get(path))?;
            }
        }
        let mut exports: Vec<_> = exports.into_values().collect();
        exports.sort_by_cached_key(|export| export.definition.definition_identity());
        let identities: Vec<_> = exports
            .iter()
            .map(|export| export.definition.definition_identity())
            .collect();
        hirsel_sdk::check_export_keys(
            exports
                .iter()
                .zip(&identities)
                .map(|(export, identity)| (&export.key, identity.as_bytes())),
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        let (indirect, map_key) = proof.calls.finish()?;
        let bodies = proof.bodies.clone().into_iter().collect();
        // The host evaluates only these checked metadata functions. They never
        // become dispatch targets or link roots in the guest.
        for export in &exports {
            if let Some(entry) = self.adapters.and_then(|a| a.get(&export.definition)) {
                proof.export(export, Some(&frame::metadata(entry)))?;
            }
        }
        self.descriptor = Some((
            ComputeDescriptor {
                abi: 2,
                target: self.target.triple().into(),
                layout: self.target.layout_id().into(),
                features: if self.target == BuildTarget::Wasm32 {
                    BuildTarget::Wasm32
                        .llvm_features()
                        .split(',')
                        .map(|feature| feature.trim_start_matches('+').into())
                        .collect()
                } else {
                    Vec::new()
                },
                compiler: product.compiler.0,
                state: state.map(|state| state.path().clone()),
                exports,
                indirect,
                bodies,
            },
            map_key,
        ));
        Ok(())
    }
}
