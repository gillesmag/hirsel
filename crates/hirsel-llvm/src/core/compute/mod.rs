//! The Wasm32 compute path of V2: CoreIR lowered through LLVM to Wasm, reachable
//! only from the gate harnesses until it replaces the C path.
//!
//! A closed module, its functions classified D or F (W2), is planned once
//! ([`plan`]); then each partition's D functions lower as ordinary functions
//! (W3) and its F functions as step functions over their frames (W4), into
//! their own object, and the closing unit (P5) into the last. A module this path
//! does not lower yet is refused whole, naming the lane that owns what it needs;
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
    /// `Report::trace` names it. Only `link_dform`, the gate harnesses' link, sets it.
    pub trace: bool,
}

/// The trace words, [`TRACE_CAP`] of them; a count past the cap is an overflow.
pub const TRACE: &str = "hirsel_g1_trace";
pub const TRACE_COUNT: &str = "hirsel_g1_trace_count";
pub const TRACE_CAP: u64 = 4096;

/// A closed compute module and what lowering it reads beside it.
pub struct Input<'a> {
    pub module: &'a Module,
    /// The module's Wasm32 recipes.
    pub recipes: &'a [RecipeRow],
    pub failures: &'a failure::Failures,
    /// The functions `hc_begin` names, in entry order.
    pub exports: &'a [FuncId],
    pub profile: Profile,
}

/// The V2 lane that owns what a refused module needs, in the order a module
/// needing several is refused for: the last first.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Owner {
    L3a,
    L3c,
}

#[derive(Debug)]
pub enum Lowering {
    /// The module needs what `owner` lands.
    Refused {
        owner: Owner,
        reason: String,
    },
    Error(String),
}

impl fmt::Display for Lowering {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { owner, reason } => write!(f, "refused {owner:?}: {reason}"),
            Self::Error(e) => f.write_str(e),
        }
    }
}

type Lower<T> = std::result::Result<T, Lowering>;

fn refuse<T>(owner: Owner, reason: impl Into<String>) -> Lower<T> {
    Err(Lowering::Refused {
        owner,
        reason: reason.into(),
    })
}

impl From<Error> for Lowering {
    fn from(e: Error) -> Self {
        Self::Error(e.to_string())
    }
}

impl From<std::io::Error> for Lowering {
    fn from(e: std::io::Error) -> Self {
        Self::Error(e.to_string())
    }
}

/// Whether any function of `module` is F under G0's options: G1's eligible
/// programs are those with none.
pub fn has_f(module: &Module) -> bool {
    let classes = classify::classify(module, g0_options());
    (0..module.functions.len()).any(|i| classes.form(FuncId(i as u32)) == Some(classify::Form::F))
}

/// The classification the D path is gated on: G0's options.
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
    live(input, &dform::Plan::new(input.module).classes)
}

/// Every non-core source site, numbered from 1 (W1.5: sites are words).
fn sites(module: &Module) -> BTreeMap<(u32, u32), u64> {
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

/// The module's plan, or the lane that owns what it needs. Every function is
/// unshared until the cut is known.
pub(in crate::core) fn plan(input: &Input<'_>) -> Lower<ModulePlan> {
    let module = input.module;
    let frame = dform::Plan::new(module);
    let live = live(input, &frame.classes);
    close::unbound(input)?;
    let mut by_symbol = BTreeMap::new();
    for &f in &live {
        if by_symbol.insert(frame.name(f), f).is_some() {
            return Err(Lowering::Error(format!(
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
    for name in sink.unresolved().map_err(Lowering::Error)? {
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
