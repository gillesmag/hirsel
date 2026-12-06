//! The Wasm32 compute path of V2: CoreIR lowered through LLVM to Wasm, reachable
//! only from the gate harnesses until it replaces the C path.
//!
//! [`lower`] takes a closed module, classified D or F (W2), and emits each D
//! function as an ordinary function (W3) and each F function as a step function
//! over its frame (W4), then the closing unit (P5). A module this path
//! does not lower yet is refused whole, naming the lane that owns what it needs;
//! there is no per-function fallback.

pub mod classify;
mod close;
mod dform;
mod drop;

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
}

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
    L3f,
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

/// The refusals found before any code is emitted: the highest owner wins.
/// Frames carry words (W4.1), so a vector may not live in an F function or
/// cross a code pointer's call.
fn prescan(
    input: &Input<'_>,
    classes: &classify::Classification,
    live: &BTreeSet<FuncId>,
) -> Lower<()> {
    let module = input.module;
    let vector = |t: &Ty| matches!(t, Ty::Vector(_));
    let signature_vector = |f: FuncId| {
        let sig = &module.signatures[module.functions[f.index()].signature.index()];
        sig.results.iter().any(vector)
            || sig
                .params
                .iter()
                .any(|p| matches!(p, Param::Value(t) if vector(t)))
    };
    let mut found: Option<(Owner, String)> = None;
    let mut note = |owner: Owner, reason: String| {
        if found.as_ref().is_none_or(|(o, _)| owner > *o) {
            found = Some((owner, reason));
        }
    };
    for &id in live {
        let f = &module.functions[id.index()];
        let Some(body) = &f.body else { continue };
        let name = || module.render_instance(f.instance);
        let holds = body.values.iter().any(vector)
            || body
                .slots
                .iter()
                .chain(body.addresses.iter().map(|a| &a.ty))
                .any(|t| matches!(t, PlaceTy::Value(t) if vector(t)));
        if holds && classes.form(id) == Some(classify::Form::F) {
            note(Owner::L3f, format!("{} is F and holds a vector", name()));
        }
        for inst in &body.insts {
            if let Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } = *inst
                && signature_vector(function)
            {
                note(
                    Owner::L3f,
                    format!("{} takes a code pointer over a vector", name()),
                );
            }
        }
    }
    match found {
        Some((owner, reason)) => refuse(owner, reason),
        None => Ok(()),
    }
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

/// Lowers `input` into `sink`: the module's statics, each live D function, the
/// closing unit, then the declarations they name.
pub(in crate::core) fn lower(input: &Input<'_>, sink: &mut dyn Sink) -> Lower<()> {
    let plan = dform::Plan::new(input.module);
    let live = live(input, &plan.classes);
    prescan(input, &plan.classes, &live)?;
    let sites = sites(input.module);
    let mut unit = close::Unit::default();
    close::statics(input, sink)?;
    for &f in &live {
        dform::function(input, &plan, &sites, f, sink, &mut unit)?;
    }
    close::close(input, &plan, sink, &mut unit)?;
    let attrs = FnAttrs {
        nounwind: true,
        ..FnAttrs::default()
    };
    for (name, sig) in &unit.declared {
        sink.declare(name, sig, &attrs);
    }
    Ok(())
}

/// The module as LLVM text.
pub fn text(input: &Input<'_>) -> Lower<String> {
    let mut sink = sink::TextSink::default();
    lower(input, &mut sink)?;
    Ok(sink.finish())
}

/// The module as a Wasm32 object.
#[cfg(hirsel_lazy_core)]
pub fn object(input: &Input<'_>) -> Lower<Vec<u8>> {
    let context = std::rc::Rc::new(
        crate::construction::Context::new().map_err(|e| Lowering::Error(e.to_string()))?,
    );
    let mut sink = sink::native::NativeSink::new(context);
    lower(input, &mut sink)?;
    let module = sink.finish().map_err(Lowering::Error)?;
    crate::loader::compute(module).map_err(Lowering::Error)
}
