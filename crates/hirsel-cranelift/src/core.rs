//! CoreIR emission.
//!
//! Scalars, checked failure and explicit cleanup edges use the frozen CoreIR
//! function ABI. Native memory calls use the separately declared core runtime C
//! ABI.

use cranelift_codegen::ir::{self, AbiParam, InstBuilder, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, Linkage, Module as _};
use cranelift_object::{ObjectBuilder, ObjectModule};
use hirsel_core_ids::native_import::{self, *};
use hirsel_core_ir::{self as c, *};
use hirsel_core_layout::{CAbi, Target};

use hirsel_core_layout::abi_layout as memory_layout;

mod abi;
pub use abi::{Signature as NativeSignature, c_param};
mod batch;
pub use batch::BatchEmitter;
use batch::{Isas, REUSED, reused_isas};
mod calls;
mod cleanup_plan;

pub use c::source::CleanupObjects;

fn object_module(isa: cranelift_codegen::isa::OwnedTargetIsa, name: &str) -> Result<ObjectModule> {
    let mut builder =
        ObjectBuilder::new(isa, name, cranelift_module::default_libcall_names()).map_err(error)?;
    builder
        .per_function_section(true)
        .per_data_object_section(true);
    Ok(ObjectModule::new(builder))
}
mod case;
mod cfg;
mod contain;
mod coverage;
pub use coverage::place_record as place_coverage_record;
mod debug;
mod drop;
mod failure;
mod fast;
mod float_simd;
mod function;
mod growth;
mod held;
mod law;
mod memory;
mod place;
pub mod profile;
mod scalar;
mod simd;
mod sites;
mod storage;
mod task_entry;
mod tasks;
#[cfg(test)]
mod tests;

/// Why a CoreIR module could not be emitted.
#[derive(Debug)]
pub enum Error {
    Target(String),
    Unsupported(String),
    Backend(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target(s) | Self::Unsupported(s) | Self::Backend(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

/// Whether this engine implements the requested target's native ABI and
/// object format: every Hirsel target, ELF and Mach-O alike.
pub fn supports_target(triple: &str) -> bool {
    Target::from_triple(triple).is_some()
}

/// Target and optimization policy for CoreIR emission.
pub struct Options<'a> {
    pub target: &'a str,
    pub codegen: hirsel_core_ids::CodegenProfile,
    /// Emit source-independent line and subprogram rows for link-time binding.
    pub debug_lines: bool,
}

/// A relocatable object. Its symbols use CoreIR instance identities.
pub use c::source::NativeObject as Object;

fn unsupported(message: impl Into<String>) -> Error {
    Error::Unsupported(message.into())
}
fn error(e: impl std::fmt::Display) -> Error {
    Error::Backend(e.to_string())
}
/// A codegen failure, with the verifier's findings when it refused the body.
fn codegen(e: cranelift_codegen::CodegenError) -> Error {
    match e {
        cranelift_codegen::CodegenError::Verifier(errors) => {
            error(format!("Verifier errors:\n{errors}"))
        }
        e => error(e),
    }
}

fn ty(t: Ty) -> ir::Type {
    match t {
        Ty::Ptr(_) | Ty::Scalar(Scalar::I64 | Scalar::U64) => types::I64,
        Ty::Scalar(Scalar::Bool | Scalar::I8 | Scalar::U8) => types::I8,
        Ty::Scalar(Scalar::I16 | Scalar::U16) => types::I16,
        Ty::Scalar(Scalar::Char | Scalar::I32 | Scalar::U32) => types::I32,
        Ty::Scalar(Scalar::F32) => types::F32,
        Ty::Scalar(Scalar::F64) => types::F64,
        Ty::Vector(_) => types::I8X16,
    }
}

const RAW_PTR: Ty = Ty::Ptr(hirsel_core_layout::PtRef(0));

pub(super) struct Compilation {
    codegen: cranelift_codegen::Context,
    frontend: FunctionBuilderContext,
}

#[derive(Clone, Copy)]
pub enum TestHooks {
    None,
    Admission,
    AdmissionAndDrops,
}

pub(super) struct Tables<'a> {
    input: &'a c::Module,
    failures: &'a c::failure::Failures,
    layouts: &'a [hirsel_core_layout::RecipeRow],
    signatures: &'a [abi::Signature],
    private: &'a [Option<(abi::Signature, cranelift_module::FuncId)>],
    pack_signatures: &'a [Option<abi::Signature>],
    call_layouts: &'a c::native_layout::CallLayouts,
    functions: &'a [cranelift_module::FuncId],
    statics: &'a [cranelift_module::DataId],
    /// By function, its static descriptor when a body of this unit describes it.
    descriptors: &'a [Option<cranelift_module::DataId>],
    glues: &'a drop::Glues,
    task_entries: &'a task_entry::Glues,
    trace_drops: bool,
    test_admissions: bool,
    observe_charge: bool,
    debug: bool,
    c_abi: CAbi,
    /// The backtracking ISA used to compact a large single-pass frame.
    fallback: Option<&'a dyn cranelift_codegen::isa::TargetIsa>,
    unwind: &'a std::cell::RefCell<crate::unwind::Unwind>,
    site_symbols: std::cell::RefCell<std::collections::HashMap<ItemId, cranelift_module::DataId>>,
    site_constants: std::cell::RefCell<sites::Constants>,
    runtimes: std::cell::RefCell<calls::Imports>,
}

impl Tables<'_> {
    fn define(
        &self,
        observer: &impl profile::Observer,
        object: &mut ObjectModule,
        function: cranelift_module::FuncId,
        context: &mut cranelift_codegen::Context,
    ) -> Result<()> {
        define(observer, object, self.fallback, function, context)?;
        self.unwind
            .borrow_mut()
            .record(object.isa(), function, context)
    }
}

/// Functions compiled with the single-pass allocator in this process, and
/// those of them recompiled with backtracking (`hirsel-build-work`).
static SINGLE_PASS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `[single-pass compilations, backtracking fallbacks]` so far in this process.
pub fn allocator_counts() -> [u64; 2] {
    use std::sync::atomic::Ordering::Relaxed;
    [SINGLE_PASS.load(Relaxed), FALLBACKS.load(Relaxed)]
}

/// Compile `context` as `object`'s `function` and define it. Dev objects
/// compile with the single-pass allocator, which gives each spilled value
/// its own stack home. A body with a large spill area or an oversized frame is
/// compiled again with `fallback`, the backtracking allocator, which reuses
/// homes across disjoint ranges. The choice is a function of the body alone,
/// so an object is the same bytes in every build.
fn define(
    observer: &impl profile::Observer,
    object: &mut ObjectModule,
    fallback: Option<&dyn cranelift_codegen::isa::TargetIsa>,
    function: cranelift_module::FuncId,
    context: &mut cranelift_codegen::Context,
) -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    // Both supported C ABIs use at most two linkage words above FP
    // (saved FP and return address). Cranelift includes outgoing arguments,
    // saves, explicit slots and register spills in its final SP-to-FP span.
    let frame = |context: &cranelift_codegen::Context| {
        let layout = context
            .compiled_code()
            .expect("compiled function")
            .buffer
            .frame_layout()
            .expect("Cranelift emits frame layout");
        let slots_end = context
            .func
            .sized_stack_slots
            .iter()
            .map(|(slot, data)| layout.stackslots[slot].offset + data.size)
            .max()
            .unwrap_or(0);
        (
            u64::from(layout.frame_to_fp_offset) + 16,
            layout.frame_to_fp_offset - slots_end,
        )
    };
    let ceiling = hirsel_core_layout::stack::FRAME_CEILING;
    observer
        .compile(object, function, object.isa(), context)
        .map_err(codegen)?;
    let (mut size, above_slots) = frame(context);
    if let Some(fallback) = fallback {
        SINGLE_PASS.fetch_add(1, Relaxed);
        // Single-pass gives each value live across a block boundary a spill
        // home, even when earlier homes are dead. Compact a frame when the
        // spills and saved registers alone exceed the small-leaf budget. A recursive caller can
        // exhaust its task stack well below the limit for one frame.
        if size > ceiling || u64::from(above_slots) > c::STACK_LEAF_SLOT_BYTES {
            FALLBACKS.fetch_add(1, Relaxed);
            // At opt_level none the passes before lowering are idempotent,
            // so this is the backtracking compilation of the same body.
            // Release the first machine code and analyses before allowing
            // the backtracking allocator to grow its live ranges.
            let mut fresh = object.make_context();
            std::mem::swap(&mut fresh.func, &mut context.func);
            *context = fresh;
            observer
                .compile(object, function, fallback, context)
                .map_err(codegen)?;
            size = frame(context).0;
        }
    }
    if size > ceiling {
        let name = object
            .declarations()
            .get_function_decl(function)
            .linkage_name(function);
        return Err(error(format!(
            "FAIL-17: {name} needs a native frame of {size} bytes, past the {ceiling}-byte ceiling"
        )));
    }
    let code = context.compiled_code().expect("compiled function");
    let relocs = code
        .buffer
        .relocs()
        .iter()
        .map(|reloc| cranelift_module::ModuleReloc::from_mach_reloc(reloc, &context.func, function))
        .collect::<Vec<_>>();
    object
        .define_function_bytes(
            function,
            u64::from(code.buffer.alignment),
            code.buffer.data(),
            &relocs,
        )
        .map_err(error)
}

/// The ISA for `target`: optimizing or not, with the single-pass or the
/// backtracking register allocator.
fn isa(
    target: Target,
    profile: hirsel_core_ids::CodegenProfile,
    single_pass: bool,
) -> Result<cranelift_codegen::isa::OwnedTargetIsa> {
    let refuse = |message: String| Error::Target(format!("{}: {message}", target.triple()));
    // Inline probes touch every page of a large frame; the stride is the page.
    let probe = target.page_log2().to_string();
    let mut flags = settings::builder();
    for (name, value) in [
        ("is_pic", "true"),
        (
            "enable_verifier",
            if cfg!(any(debug_assertions, test)) {
                "true"
            } else {
                "false"
            },
        ),
        ("enable_pinned_reg", "true"),
        // A scalar pair and the internal failure status can occupy three GPRs.
        ("enable_llvm_abi_extensions", "true"),
        (
            "opt_level",
            match profile {
                hirsel_core_ids::CodegenProfile::Dev => "none",
                hirsel_core_ids::CodegenProfile::Speed => "speed",
                hirsel_core_ids::CodegenProfile::Size => "speed_and_size",
            },
        ),
        (
            "regalloc_algorithm",
            if single_pass {
                "single_pass"
            } else {
                "backtracking"
            },
        ),
    ]
    .into_iter()
    .chain([
        ("enable_probestack", "true"),
        ("probestack_strategy", "inline"),
        ("probestack_size_log2", probe.as_str()),
    ]) {
        flags.set(name, value).map_err(|e| refuse(e.to_string()))?;
    }
    let mut isa = cranelift_codegen::isa::lookup_by_name(target.cranelift_triple())
        .map_err(|e| refuse(e.to_string()))?;
    match target.arch() {
        hirsel_core_layout::Arch::X86_64 => {
            for feature in hirsel_core_layout::isa::X86_64_BASE.cranelift_features() {
                isa.enable(feature).map_err(|e| refuse(e.to_string()))?;
            }
        }
        hirsel_core_layout::Arch::Aarch64 => {
            if let Some(apple) = target.apple() {
                for feature in apple.cranelift_features {
                    isa.enable(feature).map_err(|e| refuse(e.to_string()))?;
                }
            }
        }
    }
    isa.finish(settings::Flags::new(flags))
        .map_err(|e| refuse(e.to_string()))
}

/// Emit scalar-only CoreIR directly to a Linux x86-64 or AArch64 C-ABI object. Modules with
/// declared types use [`emit_object_with_layouts`] and producer layout recipes. CoreIR is a trusted compiler product;
/// this entry does not invoke its well-formedness checker or the old pipeline.
pub fn emit_object(
    input: &c::Module,
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
) -> Result<Object> {
    emit_object_with_layouts(input, &[], options, object_key)
}

/// Emit with the producer's already-computed layout recipes. The recipe table
/// corresponds to `input.types`; the backend reads it without recomputing layouts.
pub fn emit_object_with_layouts(
    input: &c::Module,
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
) -> Result<Object> {
    emit(
        input,
        &input.link_symbols(),
        layouts,
        options,
        object_key,
        TestHooks::None,
        false,
        None,
        &(),
    )
}

/// Native fixture entry. Trace instrumentation is absent from ordinary emission.
#[doc(hidden)]
pub fn emit_object_for_test(
    input: &c::Module,
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
) -> Result<Object> {
    emit_object_for_test_observed(input, layouts, options, object_key, false)
}

/// Native observation fixture, retaining the admission injector and cleanup trace.
#[doc(hidden)]
pub fn emit_object_for_test_observed(
    input: &c::Module,
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
    observe_charge: bool,
) -> Result<Object> {
    emit(
        input,
        &input.link_symbols(),
        layouts,
        options,
        object_key,
        TestHooks::AdmissionAndDrops,
        observe_charge,
        None,
        &(),
    )
}
/// Emit with diagnostic stage observation. Ordinary emission uses a zero-sized
/// observer whose hooks disappear during Rust compilation.
#[doc(hidden)]
pub fn emit_object_profiled(
    input: &c::Module,
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
    observer: &impl profile::Observer,
) -> Result<Object> {
    emit(
        input,
        &input.link_symbols(),
        layouts,
        options,
        object_key,
        TestHooks::None,
        false,
        None,
        observer,
    )
}
/// Optional diagnostic emission; timings of these objects are not performance samples.
/// `symbols` are `input`'s [`c::Module::link_symbols`], which a caller that already
/// holds its rows' identities names without recomputing their closures.
pub fn emit_object_with_charge_observation(
    input: &c::Module,
    symbols: &[String],
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
    observe_charge: bool,
) -> Result<Object> {
    emit(
        input,
        symbols,
        layouts,
        options,
        object_key,
        TestHooks::None,
        observe_charge,
        None,
        &(),
    )
}
/// Emit an instance that imports its cleanup, publishing the definitions via
/// `cache`. Standalone object emission instead materializes the same plans
/// beside their caller (e.g. for a single-unit C link).
#[allow(clippy::too_many_arguments)]
pub fn emit_instance(
    input: &c::Module,
    symbols: &[String],
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
    observe_charge: bool,
    hooks: TestHooks,
    cache: &mut dyn CleanupObjects,
) -> Result<Object> {
    emit(
        input,
        symbols,
        layouts,
        options,
        object_key,
        hooks,
        observe_charge,
        Some(cache),
        &(),
    )
}

/// A descriptor this unit defines: its symbol, the function and revision
/// carrier it names, and its bytes with both distance words zero.
struct Descriptor {
    id: cranelift_module::DataId,
    code: cranelift_module::FuncId,
    carrier: cranelift_module::DataId,
    image: Vec<u8>,
}

/// Each function a body of this unit describes (`Inst::DescriptorRef`), its
/// descriptor `{code, length, revision}` then the identity bytes, defined weak
/// beside the described instance: every unit that describes it defines
/// it, and the linker keeps one per program, as it keeps one body. `code` and
/// `revision` are the distances from the descriptor to the function and to its
/// revision root's carrier (`c::Module::revision_root`), which the link
/// resolves ([`write_descriptors`]). A carrier is a length word then 32
/// revision bytes: an item's this unit defines weak as zeros and a link that
/// knows the reach defines over it; an intrinsic's holds its revision.
fn descriptors(
    object: &mut ObjectModule,
    input: &c::Module,
    symbols: &[String],
    functions: &[cranelift_module::FuncId],
) -> Result<(Vec<Option<cranelift_module::DataId>>, Vec<Descriptor>)> {
    let mut descriptors = vec![None; input.functions.len()];
    let mut defined = std::collections::HashSet::new();
    let mut revisions = std::collections::HashSet::new();
    let mut spawnable = std::collections::HashSet::new();
    let mut images = Vec::new();
    for body in input.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            let c::Inst::DescriptorRef {
                function,
                identity,
                spawn,
                ..
            } = *inst
            else {
                continue;
            };
            let name = input.descriptor_symbol(function, &symbols[function.index()]);
            // A function made a plain `fn(take X) -> R` value: the link joins
            // its descriptor to the spawn entry of its rows by this marker's
            // name ([`c::spawnable_symbol`]).
            if let Some(spawn) = spawn {
                let marker = c::spawnable_symbol(&name, input.spawn_key(spawn));
                if spawnable.insert(marker.clone()) {
                    let id = object
                        .declare_data(&marker, Linkage::Preemptible, false, false)
                        .map_err(error)?;
                    let mut data = DataDescription::new();
                    data.define_zeroinit(1);
                    object.define_data(id, &data).map_err(error)?;
                }
            }
            if descriptors[function.index()].is_some() {
                continue;
            }
            let id = object
                .declare_data(&name, Linkage::Preemptible, false, false)
                .map_err(error)?;
            descriptors[function.index()] = Some(id);
            // Two rows of one code identity name one descriptor.
            if !defined.insert(id) {
                continue;
            }
            let root = input.revision_root(function);
            let revision = object
                .declare_data(
                    &c::revision_symbol(root.identity().digest()),
                    Linkage::Preemptible,
                    false,
                    false,
                )
                .map_err(error)?;
            if revisions.insert(revision) {
                let mut carrier = DataDescription::new();
                carrier.set_align(8);
                match &root {
                    c::RevisionRoot::Item(_) => carrier.define_zeroinit(40),
                    c::RevisionRoot::Intrinsic(identity) => {
                        let mut row = 32u64.to_le_bytes().to_vec();
                        row.extend_from_slice(&c::intrinsic_revision(identity).0);
                        carrier.define(row.into_boxed_slice());
                    }
                }
                object.define_data(revision, &carrier).map_err(error)?;
            }
            let bytes = input.statics[identity.index()].literal_bytes().unwrap();
            let mut image = Vec::with_capacity(24 + bytes.len());
            image.extend_from_slice(&[0; 8]);
            image.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            image.extend_from_slice(&[0; 8]);
            image.extend_from_slice(bytes);
            images.push(Descriptor {
                id,
                code: functions[function.index()],
                carrier: revision,
                image,
            });
        }
    }
    Ok((descriptors, images))
}

/// Defines each descriptor in read-only data with its two distance words: the
/// link resolves `target - descriptor`, so a load relocates no descriptor.
/// The module's own data relocations are all absolute addresses, so these are
/// written to the finished object.
fn write_descriptors(
    product: &mut cranelift_object::ObjectProduct,
    descriptors: &[Descriptor],
    format: hirsel_core_layout::ObjectFormat,
) -> Result<()> {
    use cranelift_object::object;
    use object::write::{Relocation, StandardSection};
    let section = product.object.section_id(StandardSection::ReadOnlyData);
    let absolute = object::RelocationFlags::Generic {
        kind: object::RelocationKind::Absolute,
        encoding: object::RelocationEncoding::Generic,
        size: 64,
    };
    // ELF applies S + A - P, with P the address of the word.
    let relative = match product.object.architecture() {
        object::Architecture::X86_64 => object::elf::R_X86_64_PC64,
        object::Architecture::Aarch64 => object::elf::R_AARCH64_PREL64,
        other => return Err(error(format!("no descriptor relocation for {other:?}"))),
    };
    for descriptor in descriptors {
        let symbol = product.data_symbol(descriptor.id);
        let base = product
            .object
            .add_symbol_data(symbol, section, &descriptor.image, 8);
        let targets = [
            (0, product.function_symbol(descriptor.code)),
            (16, product.data_symbol(descriptor.carrier)),
        ];
        for (word, target) in targets {
            match format {
                hirsel_core_layout::ObjectFormat::Elf => product.object.add_relocation(
                    section,
                    Relocation {
                        offset: base + word,
                        symbol: target,
                        addend: word as i64,
                        flags: object::RelocationFlags::Elf { r_type: relative },
                    },
                ),
                hirsel_core_layout::ObjectFormat::MachO => {
                    product.object.add_relocation_with_subtractor(
                        section,
                        Relocation {
                            offset: base + word,
                            symbol: target,
                            addend: 0,
                            flags: absolute,
                        },
                        Some(symbol),
                    )
                }
            }
            .map_err(error)?;
        }
    }
    Ok(())
}

fn emit(
    input: &c::Module,
    symbols: &[String],
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &Options<'_>,
    object_key: hirsel_core_ids::ContentHash,
    test_hooks: TestHooks,
    observe_charge: bool,
    cache: Option<&mut dyn CleanupObjects>,
    observer: &impl profile::Observer,
) -> Result<Object> {
    let target = Target::from_triple(options.target)
        .ok_or_else(|| Error::Target(format!("{}: not a Hirsel target", options.target)))?;
    let isas = {
        let _span = observer.enter("isa_setup");
        reused_isas(target, options.codegen)?
    };
    let mut scratch = REUSED.with_borrow_mut(|reused| reused.scratch.take());
    let result = emit_with(
        std::borrow::Cow::Borrowed(input),
        symbols,
        layouts,
        target,
        &isas,
        options.debug_lines,
        object_key,
        test_hooks,
        observe_charge,
        cache,
        observer,
        &mut scratch,
    );
    if let Some(scratch) = scratch {
        REUSED.with_borrow_mut(|reused| reused.scratch = Some(scratch));
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn emit_with(
    input: std::borrow::Cow<'_, c::Module>,
    symbols: &[String],
    layouts: &[hirsel_core_layout::RecipeRow],
    target: Target,
    isas: &Isas,
    debug_lines: bool,
    object_key: hirsel_core_ids::ContentHash,
    test_hooks: TestHooks,
    observe_charge: bool,
    cache: Option<&mut dyn CleanupObjects>,
    observer: &impl profile::Observer,
    scratch_slot: &mut Option<Compilation>,
) -> Result<Object> {
    let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Cranelift, None);
    let setup = observer.enter("module_setup");
    let native = c::native_layout::resolve(input, layouts);
    let native = c::extent::forward_inputs(native, layouts);
    let native = c::extent::forward_moves(native, layouts);
    let native = c::specialize_stack_leaves(native, layouts);
    let input = native.as_ref();
    let failures = c::failure::Failures::with_recipes(input, layouts, |_| false);
    let c_abi = target.c_abi();
    let isa = isas.module.clone();
    let fallback = isas.fallback.as_deref();
    let object_setup = observer.enter("object_setup");
    let mut object = object_module(isa.clone(), "hirsel-core")?;
    drop(object_setup);
    let call_layouts = c::native_layout::CallLayouts::new(&input.types, layouts);
    let byte_scopes = c::byte_scopes::native_rows(
        input,
        observe_charge || !matches!(test_hooks, TestHooks::None),
    );
    let (signatures, pack_signatures) = {
        let _span = observer.enter("signature_setup");
        let signatures = input
            .signatures
            .iter()
            .map(|s| abi::Signature::new(s, &object, &call_layouts, c_abi))
            .collect::<Vec<_>>();
        let mut pack_signatures: Vec<Option<abi::Signature>> =
            (0..input.signatures.len()).map(|_| None).collect();
        for f in &input.functions {
            if f.pack_export && pack_signatures[f.signature.index()].is_none() {
                pack_signatures[f.signature.index()] = Some(abi::Signature::pack_export(
                    &input.signatures[f.signature.index()],
                    &object,
                    c_abi,
                ));
            }
            if let Some(body) = &f.body {
                for call in &body.calls {
                    if matches!(call.callee, Callee::PackExport(_))
                        && pack_signatures[call.signature.index()].is_none()
                    {
                        pack_signatures[call.signature.index()] =
                            Some(abi::Signature::pack_export(
                                &input.signatures[call.signature.index()],
                                &object,
                                c_abi,
                            ));
                    }
                }
            }
        }
        (signatures, pack_signatures)
    };
    let declarations = observer.enter("declarations");
    let mut functions = Vec::with_capacity(input.functions.len());
    debug_assert_eq!(symbols.len(), input.functions.len());
    for (f, name) in input.functions.iter().zip(symbols) {
        let sig = if f.pack_export {
            pack_signatures[f.signature.index()].as_ref().unwrap()
        } else {
            &signatures[f.signature.index()]
        };
        functions.push(
            object
                .declare_function(
                    name,
                    // Every unit that carries a body defines it weak by its code
                    // identity; the linker keeps one.
                    if f.body.is_some() {
                        Linkage::Preemptible
                    } else {
                        Linkage::Import
                    },
                    &sig.clif,
                )
                .map_err(error)?,
        );
    }
    let result_cases = c::result_cases::ResultCases::new(input, layouts);
    let private = input
        .functions
        .iter()
        .zip(symbols)
        .enumerate()
        .map(|(i, (f, name))| {
            if f.body.is_none() {
                return Ok(None);
            }
            let sig = &input.signatures[f.signature.index()];
            let ok = result_cases
                .only_ok(c::FuncId(i as u32))
                .then(|| call_layouts.ok_result(sig))
                .flatten();
            let signature = if f.pack_export {
                abi::Signature::pack_export(sig, &object, c_abi)
            } else {
                abi::Signature::body(sig, &object, &call_layouts, c_abi, ok)
            }
            .with_pinned_context(c_abi);
            let suffix = if signature.ok.is_some() {
                "ok-only"
            } else {
                "body"
            };
            let id = object
                .declare_function(&format!("{name}.{suffix}"), Linkage::Local, &signature.clif)
                .map_err(error)?;
            Ok(Some((signature, id)))
        })
        .collect::<Result<Vec<_>>>()?;
    drop(declarations);
    let static_setup = observer.enter("static_setup");
    let mut statics = Vec::new();
    // A static's local name carries its object's key, so the linked image
    // holds each once and the resident link can place an edited static's
    // section by it (incremental_link::locate). A rebuilt object renames
    // them at the same length.
    let unit = object_key.to_string();
    for (i, data) in input.statics.iter().enumerate() {
        let id = object
            .declare_data(
                &format!("hirsel.core.static.{unit}.{i}"),
                Linkage::Local,
                false,
                false,
            )
            .map_err(error)?;
        let mut desc = DataDescription::new();
        let (align, bytes) = data.native(&input.types, layouts);
        desc.define(bytes.into_owned().into_boxed_slice());
        desc.set_align(u64::from(align));
        object.define_data(id, &desc).map_err(error)?;
        statics.push(id);
    }
    let (descriptors, descriptor_images) = descriptors(&mut object, input, symbols, &functions)?;
    drop(static_setup);
    let glue_linkage = if cache.is_some() {
        Linkage::Import
    } else {
        Linkage::Preemptible
    };
    let glues = drop::Glues::declare(&mut object, input, layouts, c_abi, glue_linkage)?;
    let mut task_entries = task_entry::Glues::declare(&mut object, input, c_abi)?;
    let scratch = scratch_slot.get_or_insert_with(|| Compilation {
        codegen: object.make_context(),
        frontend: FunctionBuilderContext::new(),
    });
    let unwind = std::cell::RefCell::new(crate::unwind::Unwind::from_cie(isas.cie.clone()));
    macro_rules! tables {
        ($funcs:expr) => {
            Tables {
                input,
                failures: &failures,
                layouts,
                signatures: &signatures,
                private: &private,
                pack_signatures: &pack_signatures,
                call_layouts: &call_layouts,
                functions: $funcs,
                statics: &statics,
                descriptors: &descriptors,
                glues: &glues,
                task_entries: &task_entries,
                trace_drops: matches!(test_hooks, TestHooks::AdmissionAndDrops),
                test_admissions: !matches!(test_hooks, TestHooks::None),
                observe_charge,
                c_abi,
                fallback,
                debug: debug_lines,
                unwind: &unwind,
                site_symbols: Default::default(),
                site_constants: Default::default(),
                runtimes: Default::default(),
            }
        };
    }
    {
        let planning = tables!(&functions);
        glues.emit(&mut object, &planning, observer, scratch)?;
    }
    let glue_names = glues.plan.take().place(
        &mut object,
        &isa,
        fallback,
        &isas.cie,
        target,
        cache,
        observer,
        scratch,
        &mut unwind.borrow_mut(),
    )?;
    task_entries.define_units(&mut object, input, layouts, &functions, &glues)?;
    let tables = tables!(&functions);
    drop(setup);
    let mut debug_functions = Vec::new();
    let format = target.object_format();
    let mut fragment = c::coverage::Fragment::default();
    for (index, f) in input.functions.iter().enumerate() {
        if f.body.is_none() {
            continue;
        }
        let build = observer.enter("build_clif");
        let public = if f.pack_export {
            pack_signatures[f.signature.index()].as_ref().unwrap()
        } else {
            &signatures[f.signature.index()]
        };
        let (sig, body) = private[index]
            .as_ref()
            .expect("defined function has a private entry");
        let body = *body;
        let context = &mut scratch.codegen;
        let builder_context = &mut scratch.frontend;
        object.clear_context(context);
        context.func.signature = sig.clif.clone();
        let builder = FunctionBuilder::new(&mut context.func, builder_context);
        let record = coverage::declare(&mut object, input, c::FuncId(index as u32), format)?;
        function::emit(
            &mut object,
            builder,
            FuncId(index as u32),
            sig,
            &tables,
            record.as_ref(),
            byte_scopes
                .get(&c::FuncId(index as u32))
                .unwrap_or(c::byte_scopes::NativeRows::empty()),
        )?;
        if let Some(record) = record {
            fragment.add(input, c::FuncId(index as u32), &record.sites);
        }
        drop(build);
        tables.define(observer, &mut object, body, context)?;
        if debug_lines {
            debug_functions.push(debug::function(
                input,
                f,
                symbols[f.instance.index()].clone(),
                body,
                context.compiled_code().unwrap(),
            ));
        }
        object.clear_context(context);
        context.func.signature = public.clif.clone();
        let builder = FunctionBuilder::new(&mut context.func, builder_context);
        abi::emit_public_entry(builder, &mut object, body, c_abi, public, sig);
        tables.define(observer, &mut object, functions[index], context)?;
    }
    task_entries.emit(&mut object, &tables, observer, scratch)?;
    let _write = observer.enter("object_write");
    let origin = tables.site_constants.borrow().define(&mut object, format)?;
    let mut product = object.finish();
    glue_names.apply(&mut product);
    if let Some(origin) = origin {
        tables
            .site_constants
            .borrow()
            .measure(&mut product, origin)?;
    }
    write_descriptors(&mut product, &descriptor_images, format)?;
    drop(tables);
    unwind.into_inner().write(&mut product, format)?;
    let debug = debug_lines
        .then(|| debug::finish(input, &mut product, debug_functions, object_key, format));
    let bytes = crate::object::finish(product).map_err(error)?;
    // Release high-water Cranelift context buffers after large functions so a
    // single outlier does not pin tens of MiB across the rest of a worker batch.
    if bytes.len() >= 1 << 18 {
        *scratch_slot = None;
    }
    Ok(Object {
        bytes,
        debug,
        coverage: input.coverage.is_some().then_some(fragment),
    })
}
