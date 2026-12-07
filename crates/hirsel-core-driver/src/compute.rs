//! Admission and compilation of closed compute exports.
use crate::{CheckProduct, CheckRequest, ContentHash, CorpusManifest, DefPath, Driver, Meter};
use hirsel_core_front::Program;
use hirsel_core_ids::PackageId;
use hirsel_core_ir::{Identity, release_recipe::GrantBinding};
use hirsel_core_layout::BuildTarget;
use hirsel_sdk::Schema;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

mod attribution;
pub use attribution::RetainedSymbol;
mod calls;
mod descriptor;
mod frame;
mod link;
pub use link::{
    ComputeKit, ComputeProfile, EngineDepth, ModuleBuild, ModuleLink, ObjectCache, Observe, has_f,
    link_module,
};
mod operations;
#[cfg(test)]
mod packet_fixture;
mod schema;
mod signature;
mod walk;

/// What an export does with the artifact's state, read from its signature.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Call,
    Open,
    Step,
    View,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ComputeExport {
    pub definition: DefPath,
    pub stub_path: Vec<String>,
    pub role: Role,
    /// The parameters that cross the boundary: a step or view omits its state.
    pub parameters: Vec<Schema>,
    pub parameter_names: Vec<String>,
    pub modes: Vec<hirsel_core_front::Mode>,
    /// What crosses back. An open returns `()` or `Result[(), E]`.
    pub result: Schema,
    pub codecs: BTreeSet<Identity>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ComputeIndirect {
    pub caller: ContentHash,
    pub instruction: usize,
    pub targets: BTreeSet<ContentHash>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ComputeDescriptor {
    pub abi: u32,
    pub target: String,
    pub layout: String,
    pub features: Vec<String>,
    pub compiler: ContentHash,
    /// The type whose value stays in the instance between calls.
    pub state: Option<DefPath>,
    /// An entry ID is its index in this canonical identity order.
    pub exports: Vec<ComputeExport>,
    pub indirect: Vec<ComputeIndirect>,
    /// Content hashes of retained functions, codec bodies and computed initializers.
    pub bodies: Vec<(Identity, ContentHash)>,
}

impl ComputeDescriptor {
    pub fn hash(&self) -> io::Result<ContentHash> {
        crate::native::key("hirsel.compute.admission.v2", self)
    }
}

pub(super) struct Selection<'a> {
    roots: &'a [DefPath],
    package: &'a PackageId,
    descriptor: Option<(ComputeDescriptor, bool)>,
    target: BuildTarget,
    packet_fixture: bool,
    units: Option<&'a mut link::Units>,
    adapters: Option<&'a BTreeMap<DefPath, Identity>>,
    state: Option<&'a DefPath>,
}

impl Driver {
    /// Prove the selected product against current checked bodies, including on a cache hit.
    pub fn check_compute(
        &mut self,
        mut request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        cached: Option<&ComputeDescriptor>,
        meter: &mut Meter,
    ) -> io::Result<ComputeDescriptor> {
        let adapters =
            self.compute_frames(&mut request, package, roots, state, grants, false, meter)?;
        self.compute_selection(
            request,
            package,
            roots,
            state,
            grants,
            cached,
            meter,
            BuildTarget::Wasm32,
            false,
            None,
            Some(&adapters),
        )
        .map(|(descriptor, _)| descriptor)
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_frames(
        &mut self,
        request: &mut CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        grants: &[GrantBinding],
        packet_fixture: bool,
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
            packet_fixture,
            None,
            None,
        )?;
        Ok(frame::install(
            request,
            package,
            &source.exports,
            state,
            false,
            packet_fixture,
        ))
    }

    /// The words boundary for in-process qualification of a freestanding
    /// product: each entry takes its argument words as its wire input and
    /// returns its result words. The public build and SDK target tables are
    /// independent of this entry.
    pub fn compile_compute(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        kit: &ComputeKit,
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)> {
        self.compile_compute_boundary(
            request, package, roots, None, kit, profile, None, false, None, meter,
        )
    }

    /// The closed module a words-boundary compute build of `roots` lowers,
    /// before any engine sees it. For the gate harnesses only.
    #[doc(hidden)]
    pub fn compute_module(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        profile: ComputeProfile,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, hirsel_core_ir::Module)> {
        profile.admit(0)?;
        let mut units = link::Units::default();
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

    /// Link the checked entry set behind the compute ABI v2 call boundary.
    /// `state` names the type an open leaves in the instance.
    #[allow(clippy::too_many_arguments)]
    pub fn compile_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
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
            Some(input_bytes),
            false,
            None,
            meter,
        )
    }

    /// Link the framed product and record the symbols retained by the final linker.
    #[allow(clippy::too_many_arguments)]
    pub fn measure_compute_abi(
        &mut self,
        request: CheckRequest,
        package: &PackageId,
        roots: &[DefPath],
        state: Option<&DefPath>,
        kit: &ComputeKit,
        profile: ComputeProfile,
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
            Some(input_bytes),
            false,
            Some(&mut symbols),
            meter,
        )?;
        Ok((wasm, symbols))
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
        input_bytes: Option<u32>,
        packet_fixture: bool,
        symbols: Option<&mut Vec<RetainedSymbol>>,
        meter: &mut Meter,
    ) -> io::Result<(ComputeDescriptor, Vec<u8>)> {
        profile.admit(input_bytes.unwrap_or(0))?;
        let mut request = request;
        let store = request.store.clone();
        let adapters = if input_bytes.is_some() {
            self.compute_frames(
                &mut request,
                package,
                roots,
                state,
                &[],
                packet_fixture,
                meter,
            )?
        } else {
            BTreeMap::new()
        };
        let mut units = link::Units::default();
        let (descriptor, map_key) = self.compute_selection(
            request,
            package,
            roots,
            state,
            &[],
            None,
            meter,
            BuildTarget::Wasm32,
            packet_fixture,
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
        let roles: Vec<u8> = descriptor.exports.iter().map(|e| e.role as u8).collect();
        let Some(input_bytes) = input_bytes else {
            let build = link::ModuleBuild::new(self.compiler.0);
            let words = hirsel_llvm_lazy::core::compute::Boundary::Words;
            let linked = link::link(
                &module, &exports, kit, profile, words, &revisions, &build, None,
            )?;
            return Ok((descriptor, linked.wasm));
        };
        let boundary = hirsel_llvm_lazy::core::compute::Boundary::Frame {
            input_bytes,
            roles: &roles,
            map_key,
            packet_fixture,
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
        let pipeline = hirsel_llvm_lazy::core::compute::PIPELINE;
        // K3: every input of the link, beside the objects' own keys (P2).
        let key = crate::native::key(
            "hirsel.compute.product.v3",
            &(
                &descriptor,
                profile,
                (input_bytes, &roles, map_key, packet_fixture),
                kit.identity()?,
                link::LINK_PROFILE,
                (pipeline.passes, pipeline.codegen, pipeline.reloc),
                (self.compiler.0, crate::tool_inputs::llvm_library()?),
                &section,
            ),
        )?;
        let store = crate::Store::cas(&store)?;
        if !packet_fixture
            && symbols.is_none()
            && let Some(wasm) = store.get(key)?
        {
            hirsel_core_contained::compile::check_compute_abi(&wasm, profile.memory_pages)
                .map_err(io::Error::other)?;
            hirsel_core_contained::compile::compute_descriptor(&wasm).map_err(io::Error::other)?;
            if !wasm.ends_with(&section) {
                return Err(io::Error::other(
                    "cached compute descriptor differs from checked product",
                ));
            }
            return Ok((descriptor, wasm));
        }
        let build = link::ModuleBuild {
            cache: Some(link::ObjectCache::Store(&store)),
            ..link::ModuleBuild::new(self.compiler.0)
        };
        let mut wasm = link::link(
            &module, &exports, kit, profile, boundary, &revisions, &build, symbols,
        )?
        .wasm;
        wasm.extend(section);
        if !packet_fixture {
            store.put_keyed(key, &wasm)?;
        }
        Ok((descriptor, wasm))
    }

    /// Build the same framed exports for the native executable runner, returning
    /// its linked source map for cause-site comparison.
    pub fn compile_compute_native(
        &mut self,
        mut request: CheckRequest,
        package: &PackageId,
        exports: &[ComputeExport],
        state: Option<&DefPath>,
        options: &crate::NativeOptions,
        meter: &mut Meter,
    ) -> Result<(crate::BuildProduct, hirsel_core_ir::source::SourceMap), crate::NativeStop> {
        let adapters = frame::install(&mut request, package, exports, state, true, false);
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
        packet_fixture: bool,
        units: Option<&mut link::Units>,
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
            packet_fixture,
            units,
            adapters,
            state,
        };
        let product = hirsel_core_ids::published::catch_io(|| {
            self.check_inner::<false>(
                request,
                meter,
                None,
                false,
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
    pub(super) fn admit(
        &mut self,
        program: &Program<'_>,
        product: CheckProduct,
        inputs: &CorpusManifest,
        tests: impl Iterator<Item = hirsel_core_resolve::SourceId> + Clone,
    ) -> io::Result<CheckProduct> {
        if !product.accepted() {
            return Ok(product);
        }
        let product =
            crate::checked::finish_authority(product, inputs, false, tests.clone(), None)?;
        let mut tests: BTreeSet<_> = tests.collect();
        if let Some(image) = &product.image {
            tests.extend(&image.directory()?.test_sources);
        }
        self.check(program, &product, &tests)?;
        Ok(product)
    }

    fn check(
        &mut self,
        program: &Program<'_>,
        product: &CheckProduct,
        tests: &BTreeSet<hirsel_core_resolve::SourceId>,
    ) -> io::Result<()> {
        let mut exports = BTreeMap::new();
        let mut proof = walk::Proof::new(
            program,
            product,
            self.target,
            self.packet_fixture,
            self.units.as_deref_mut(),
        );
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
                return Err(io::Error::other(format!(
                    "{path}: duplicate compute export"
                )));
            }
            let export = signature::export(
                program,
                path,
                state.as_mut(),
                self.packet_fixture,
                &mut proof.resolver,
            )?;
            exports.insert(path.clone(), export);
        }
        if let Some(state) = &state {
            state.finish(program)?;
        }
        if let Some(adapters) = self.adapters {
            for (path, export) in &exports {
                proof.export(export, adapters.get(path))?;
            }
        }
        let mut exports: Vec<_> = exports.into_values().collect();
        exports.sort_by_cached_key(|export| export.definition.definition_identity());
        let paths: Vec<_> = exports
            .iter()
            .map(|export| export.stub_path.clone())
            .collect();
        if let Some((a, b)) = hirsel_sdk::path_collision(&paths) {
            return Err(io::Error::other(format!(
                "{} and {}: colliding compute stub paths",
                exports[a].definition, exports[b].definition
            )));
        }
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
                // W12: the features every compute object is compiled for.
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
