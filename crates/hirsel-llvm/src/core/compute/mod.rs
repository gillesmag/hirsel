//! The Wasm32 compute path of V2: CoreIR lowered through LLVM to Wasm.
//!
//! A closed module, its functions classified D or F (W2), is planned once
//! ([`plan`]); then each partition's D functions lower as ordinary functions
//! (W3) and its F functions as step functions over their frames (W4), into
//! their own object, and the closing unit (P5) into the last. A module this path
//! does not lower is refused whole, naming the function and what it needs;
//! there is no per-function fallback.

pub mod classify;
mod close;
mod dform;
mod drop;
#[cfg(hirsel_lazy_core)]
pub use super::partition::compute_unit::{
    COMPUTE_PARTITION_INSTRUCTIONS, ComputeVisit, emit_compute_unit,
};

use super::*;
use hirsel_core_layout::{Layout, PhysicalLayout, RecipeRow, Repr};
use std::collections::BTreeMap;

const PHYSICAL: PhysicalLayout = PhysicalLayout::Wasm32;

/// What the closing unit fixes for its module.
#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub memory_bytes: u64,
    pub stack_bytes: u32,
    pub cleanup_bytes: u32,
    /// G1's cleanup trace: each drop function of a resource with a `u64` field
    /// appends that field to [`TRACE`], counting in [`TRACE_COUNT`], as Eval's
    /// `Report::trace` names it. Only the gate harnesses' links set it.
    pub trace: bool,
    /// The private packet fixture: `Secret` and `Media` are present leaves
    /// ([`hirsel_core_layout::compute_rt::present`]).
    pub packet_fixture: bool,
}

/// What crosses an entry's boundary (P5).
#[derive(Clone, Copy, Debug)]
pub enum Boundary<'a> {
    /// The gate harnesses' boundary: argument words in through the source
    /// cell, result words out through the result cell.
    Words,
    /// The product ABI: each entry is a frame adapter whose parameters are the
    /// entry cells in order and whose `u32` is the refusal kind cell 0 returns.
    Frame {
        /// The wire cap `hc_begin` holds an input to.
        input_bytes: u32,
        /// Each entry's role, in entry order.
        roles: &'a [u8],
        /// Whether the runtime keys `hirsel_invocation` from the run's map key.
        map_key: bool,
        packet_fixture: bool,
    },
}

/// What compiles each object beside its IR, which its key names (P2).
#[derive(Clone, Copy, Debug)]
pub struct Toolchain {
    /// The compiler's identity: the lowering and the bridge that runs [`PIPELINE`].
    pub compiler: hirsel_core_ids::ContentHash,
    /// The content of the libLLVM the bridge loads.
    pub engine: hirsel_core_ids::ContentHash,
}

/// The pipeline shared by compute object identity and emission (W13).
/// The bridge receives the pass pipeline, the code generation level
/// (`LLVMCodeGenOptLevel`) and the relocation model (`LLVMRelocMode`).
#[derive(Clone, Copy, Debug)]
pub struct Pipeline {
    pub passes: &'static str,
    pub min_size: bool,
    pub codegen: u32,
    pub reloc: u32,
}

impl Pipeline {
    pub fn identity(self) -> (&'static str, bool, u32, u32) {
        (self.passes, self.min_size, self.codegen, self.reloc)
    }

    pub fn for_goal(goal: hirsel_core_ids::CodegenProfile) -> std::io::Result<Self> {
        match goal {
            hirsel_core_ids::CodegenProfile::Speed => Ok(PIPELINE),
            hirsel_core_ids::CodegenProfile::Size => Ok(Self {
                min_size: true,
                ..PIPELINE
            }),
            hirsel_core_ids::CodegenProfile::Dev => {
                Err(std::io::Error::other("compute requires speed or size"))
            }
        }
    }
}

pub const PIPELINE: Pipeline = Pipeline {
    passes: "default<O2>",
    min_size: false,
    // LLVMCodeGenLevelDefault, LLVMRelocStatic.
    codegen: 2,
    reloc: 1,
};

/// How [`sites`] ranks a module's sites (W1.5). A partition names a site by
/// its rank, so a change to the ranking changes this and every key.
pub const SITE_RANK: u32 = 1;
/// How drop functions are numbered (D1): by type index. A partition names a
/// drop by its number, so a change to the numbering changes this and every key.
pub const DROP_NUMBERING: u32 = 1;

/// What an object's key hashes (P2): its constructed module printed, the
/// target, the pipeline, the toolchain, and by value or version the
/// module-wide numbers a partition reads as immediates.
pub struct ObjectKey<'a> {
    pub ir: &'a str,
    pub triple: &'a str,
    pub cpu: &'a str,
    pub features: &'a str,
    pub pipeline: Pipeline,
    pub toolchain: Toolchain,
    /// `MAX_TRANSFER` (W4.7), which every step function's guard reads.
    pub max_transfer: u64,
    pub site_rank: u32,
    pub drop_numbering: u32,
}

impl ObjectKey<'_> {
    pub fn hash(&self) -> std::io::Result<hirsel_core_ids::ContentHash> {
        let Toolchain { compiler, engine } = self.toolchain;
        hirsel_core_ids::encoding::hash_fixed(
            "hirsel.compute-partition-input.v5",
            &(
                self.ir,
                (self.triple, self.cpu, self.features),
                self.pipeline.identity(),
                (compiler, engine),
                (self.max_transfer, self.site_rank, self.drop_numbering),
            ),
        )
    }
}

/// The trace words, [`TRACE_CAP`] of them; a count past the cap is an overflow.
pub const TRACE: &str = "hirsel_g1_trace";
pub const TRACE_COUNT: &str = "hirsel_g1_trace_count";
pub const TRACE_CAP: u64 = 4096;

/// A closed compute module and what lowering it reads beside it.
pub struct Input<'a> {
    pub pipeline: Pipeline,
    pub module: &'a Module,
    /// The module's Wasm32 recipes.
    pub recipes: &'a [RecipeRow],
    pub failures: &'a failure::Failures,
    /// The functions `hc_begin` names, in entry order.
    pub exports: &'a [FuncId],
    pub profile: Profile,
    pub boundary: Boundary<'a>,
    /// Each item's revision, by revision root, as every engine reads it
    /// (PROG-9); [`revisions`] for a module that is its own program.
    pub revisions: &'a BTreeMap<hirsel_core_ir::Identity, hirsel_core_ids::ContentHash>,
    pub toolchain: Toolchain,
}

/// Each item's revision in a module that is its own program: the code
/// identity of the first function taken with that root.
pub fn revisions(
    module: &Module,
) -> BTreeMap<hirsel_core_ir::Identity, hirsel_core_ids::ContentHash> {
    let mut revisions = BTreeMap::new();
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            if let Inst::DescriptorRef { function, .. } = *inst
                && let hirsel_core_ir::RevisionRoot::Item(root) = module.revision_root(function)
            {
                revisions
                    .entry(root)
                    .or_insert_with(|| module.code_identity(function));
            }
        }
    }
    revisions
}

/// Why a module does not lower: what it needs that compute does not admit,
/// or a malformed input.
#[derive(Debug)]
pub struct Lowering(pub String);

impl fmt::Display for Lowering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

type Lower<T> = std::result::Result<T, Lowering>;

fn refuse<T>(reason: impl Into<String>) -> Lower<T> {
    Err(Lowering(reason.into()))
}

impl From<Error> for Lowering {
    fn from(e: Error) -> Self {
        Self(e.to_string())
    }
}

impl From<std::io::Error> for Lowering {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

/// Whether any function of `module` is F under G0's options: G1's eligible
/// programs are those with none.
pub fn has_f(module: &Module) -> bool {
    let classes = classify::classify(module, g0_options());
    (0..module.functions.len()).any(|i| classes.form(FuncId(i as u32)) == Some(classify::Form::F))
}

/// The classification lowering is gated on: G0's options.
pub fn g0_options() -> classify::Options {
    classify::Options {
        constants: classify::Constants::G0,
        hooks: classify::Hooks::FinalizerAndClone,
        site_word: classify::SiteWord::Indirect,
    }
}

fn needs_drop(module: &Module, recipes: &[RecipeRow], ty: TypeId) -> bool {
    module.types[ty.index()].repr == Repr::Resource || recipes[ty.index()].drop.is_some()
}

fn is_map(op: RtOp) -> bool {
    matches!(
        op,
        RtOp::MapHashWord
            | RtOp::MapStrongWord
            | RtOp::MapHashBytes
            | RtOp::MapStrongBytes
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapHashStart
            | RtOp::MapStrongStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
    )
}

/// The functions the exports reach (all of them when there are none): what is
/// lowered, and what the drop plan covers. A drop reaches the hooks of every
/// type its worklist can walk to (`classes.drop_hooks`).
fn live(input: &Input<'_>, classes: &classify::Classification) -> BTreeSet<FuncId> {
    let module = input.module;
    let mut pending: Vec<FuncId> = if input.exports.is_empty() {
        (0..module.functions.len() as u32).map(FuncId).collect()
    } else {
        input.exports.to_vec()
    };
    let mut live = BTreeSet::new();
    while let Some(f) = pending.pop() {
        let Some(body) = &module.functions[f.index()].body else {
            continue;
        };
        if !live.insert(f) {
            continue;
        }
        for call in &body.calls {
            if let Callee::Direct(target) = call.callee {
                pending.push(target);
            }
        }
        for (i, inst) in body.insts.iter().enumerate() {
            pending.extend(classes.drop_hooks.get(&(f, i)).into_iter().flatten());
            let ty = match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    pending.push(function);
                    continue;
                }
                Inst::Drop { ty, .. } | Inst::Release { ty, .. } => ty.index(),
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => ty.index(),
                _ => continue,
            };
            let row = &module.types[ty];
            pending.extend(
                [row.finalizer, row.clone]
                    .into_iter()
                    .flatten()
                    .map(|h| FuncId(h.0)),
            );
        }
    }
    live
}

/// The functions [`lower`] emits for `input`, which the drop plan covers.
pub fn lowered(input: &Input<'_>) -> BTreeSet<FuncId> {
    live(input, &classify::classify(input.module, g0_options()))
}

/// Every non-core source site, numbered from 1 (W1.5: sites are words). The
/// compute descriptor lists them in this order, so a detail's site word names
/// its entry.
pub fn sites(module: &Module) -> BTreeMap<(u32, u32), u64> {
    module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .flat_map(|b| {
            b.inst_anchors
                .iter()
                .copied()
                .chain(b.blocks.iter().map(|b| b.anchor))
        })
        .flatten()
        .filter(|anchor| !module.items[anchor.item.index()].package_is("core", "1"))
        .map(|a| (a.item.0, a.start))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(i, key)| (key, i as u64 + 1))
        .collect()
}

/// What every object of a module reads (P1, P2, W4.7): its classification
/// and names, the functions the exports reach, its sites, its frames' bytes,
/// and the descriptors it takes, each with its identity.
pub(in crate::core) struct ModulePlan {
    frame: dform::Plan,
    pub(in crate::core) live: BTreeSet<FuncId>,
    sites: BTreeMap<(u32, u32), u64>,
    frame_bytes: u64,
    descriptors: BTreeMap<FuncId, StaticId>,
    /// Each live function by its link symbol.
    by_symbol: BTreeMap<String, FuncId>,
}

impl ModulePlan {
    /// `MAX_TRANSFER` (W4.7).
    pub(in crate::core) fn max_transfer(&self) -> u64 {
        self.frame.max_transfer
    }
}

/// The module's plan, or the lane that owns what it needs. Every function is
/// unshared until the cut is known.
pub(in crate::core) fn plan(input: &Input<'_>) -> Lower<ModulePlan> {
    let module = input.module;
    let frame = dform::Plan::new(module, input.recipes);
    let live = live(input, &frame.classes);
    close::unbound(input)?;
    let mut by_symbol = BTreeMap::new();
    for &f in &live {
        if by_symbol.insert(frame.name(f), f).is_some() {
            return Err(Lowering(format!(
                "two functions share the link symbol {}",
                frame.name(f)
            )));
        }
    }
    let mut descriptors = BTreeMap::new();
    for &f in &live {
        for inst in &module.functions[f.index()].body.as_ref().unwrap().insts {
            if let Inst::DescriptorRef {
                function, identity, ..
            } = *inst
            {
                descriptors.insert(function, identity);
            }
        }
    }
    Ok(ModulePlan {
        frame_bytes: dform::frame_bytes(input, &frame, &live)?,
        frame,
        live,
        sites: sites(module),
        descriptors,
        by_symbol,
    })
}

impl ModulePlan {
    /// Each function's link symbol.
    pub(in crate::core) fn symbols(&self) -> &[String] {
        &self.frame.symbols
    }

    /// Mark each function an object other than its partition's names (P4):
    /// the exports, which the closing unit enters; the hooks, which its drop
    /// dispatch enters; each descriptor's function, whose code its descriptor
    /// holds; and each body another partition calls or takes the code of.
    pub(in crate::core) fn share(&mut self, input: &Input<'_>, parts: &[Vec<FuncId>]) {
        let module = input.module;
        let mut part = vec![usize::MAX; module.functions.len()];
        for (p, members) in parts.iter().enumerate() {
            for f in members {
                part[f.index()] = p;
            }
        }
        let closing = input
            .exports
            .iter()
            .chain(&self.frame.classes.hooks)
            .chain(self.descriptors.keys());
        let shared = &mut self.frame.shared;
        for f in closing {
            shared[f.index()] = true;
        }
        for (p, members) in parts.iter().enumerate() {
            for f in members {
                let body = module.functions[f.index()].body.as_ref().unwrap();
                let calls = body.calls.iter().filter_map(|call| match call.callee {
                    Callee::Direct(g) => Some(g),
                    _ => None,
                });
                let refs = body.insts.iter().filter_map(|inst| match *inst {
                    Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                        Some(function)
                    }
                    _ => None,
                });
                for g in calls.chain(refs) {
                    if part[g.index()] != p {
                        shared[g.index()] = true;
                    }
                }
            }
        }
    }
}

/// Lowers the functions `members` of one partition into `sink`, with the
/// statics they read and the declarations of what they name (P2, P4).
#[cfg(hirsel_lazy_core)]
pub(in crate::core) fn lower_part(
    input: &Input<'_>,
    plan: &ModulePlan,
    members: &[FuncId],
    sink: &mut sink::native::NativeSink,
) -> Lower<()> {
    let mut unit = close::Unit::default();
    close::runtime_words(sink);
    for &f in members {
        dform::function(input, &plan.frame, &plan.sites, f, sink, &mut unit)?;
    }
    close::statics(input, sink, &unit);
    declare(input, plan, sink, &unit)
}

/// Lowers the closing unit (P5) into `sink`.
#[cfg(hirsel_lazy_core)]
pub(in crate::core) fn lower_closing(
    input: &Input<'_>,
    plan: &ModulePlan,
    sink: &mut sink::native::NativeSink,
) -> Lower<()> {
    let mut unit = close::Unit::default();
    close::runtime_words(sink);
    close::close(input, plan, sink, &mut unit)?;
    close::statics(input, sink, &unit);
    declare(input, plan, sink, &unit)
}

/// Declares what the object names and another defines: the functions it
/// calls, the step entries and D functions whose code it takes, and the
/// closing unit's `activations`, profile and descriptors.
#[cfg(hirsel_lazy_core)]
fn declare(
    input: &Input<'_>,
    plan: &ModulePlan,
    sink: &mut sink::native::NativeSink,
    unit: &close::Unit,
) -> Lower<()> {
    let attrs = FnAttrs {
        nounwind: true,
        ..FnAttrs::default()
    };
    let step = FnSig::plain(Type::Void, [Type::I64]);
    for name in sink.unresolved().map_err(Lowering)? {
        if let Some(sig) = unit.declared.get(&name) {
            sink.declare(&name, sig, &attrs);
        } else if name.ends_with(".f") || name.ends_with(".t") {
            sink.declare(&name, &step, &attrs);
        } else if let Some(&f) = plan.by_symbol.get(&name) {
            let site = plan.frame.takes_site(input.module, f);
            sink.declare(&name, &dform::signature(input.module, f, site), &attrs);
        } else if name == "activations"
            || name == hirsel_core_layout::compute_rt::PROFILE
            || name.ends_with(".desc")
        {
            sink.global(&Global {
                name: name.into(),
                linkage: Linkage::External,
                constant: false,
                externally_initialized: false,
                ty: Type::I64,
                init: None,
                align: 8,
                absolute_symbol: false,
                section: None,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ids::ContentHash;

    /// P2: equal keys must compile to equal bytes, so every input an object's
    /// bytes depend on is in its key. A field left out of the hash would let a
    /// cached object outlive a change to it.
    #[test]
    fn every_object_key_field_reaches_the_hash() {
        let base = || ObjectKey {
            ir: "define void @f() {\n  ret void\n}\n",
            triple: "wasm32-unknown-unknown",
            cpu: "generic",
            features: "+simd128",
            pipeline: PIPELINE,
            toolchain: Toolchain {
                compiler: ContentHash([1; 32]),
                engine: ContentHash([2; 32]),
            },
            max_transfer: 48,
            site_rank: SITE_RANK,
            drop_numbering: DROP_NUMBERING,
        };
        let changes: [(&str, fn(&mut ObjectKey<'_>)); 14] = [
            ("ir", |k| k.ir = "define void @g() {\n  ret void\n}\n"),
            ("triple", |k| k.triple = "wasm64-unknown-unknown"),
            ("cpu", |k| k.cpu = "mvp"),
            ("features", |k| k.features = "-simd128"),
            ("passes", |k| k.pipeline.passes = "default<O3>"),
            ("min_size", |k| {
                k.pipeline = Pipeline::for_goal(hirsel_core_ids::CodegenProfile::Size).unwrap()
            }),
            ("codegen", |k| k.pipeline.codegen += 1),
            ("reloc", |k| k.pipeline.reloc += 1),
            ("compiler", |k| k.toolchain.compiler = ContentHash([3; 32])),
            ("engine", |k| k.toolchain.engine = ContentHash([3; 32])),
            ("max_transfer", |k| k.max_transfer += 16),
            ("site_rank", |k| k.site_rank += 1),
            ("drop_numbering", |k| k.drop_numbering += 1),
            ("nothing", |_| {}),
        ];
        let hash = base().hash().unwrap();
        for (field, change) in changes {
            let mut key = base();
            change(&mut key);
            let changed = key.hash().unwrap();
            assert_eq!(field == "nothing", changed == hash, "{field}");
        }
    }
}
