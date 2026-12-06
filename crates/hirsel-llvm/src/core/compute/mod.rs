//! The Wasm32 compute path of V2: CoreIR lowered through LLVM to Wasm, reachable
//! only from the gate harnesses until it replaces the C path.
//!
//! [`lower`] takes a closed module whose functions are all D (W2) and emits each
//! as an ordinary function (W3), then the closing unit (P5). A module this path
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
/// lowered, and what the drop plan covers.
fn live(input: &Input<'_>) -> BTreeSet<FuncId> {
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
        for inst in &body.insts {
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

/// The other lanes' refusals, found before any code is emitted: the highest
/// owner wins (L3f, then L3c).
fn prescan(input: &Input<'_>, live: &BTreeSet<FuncId>) -> Lower<()> {
    let module = input.module;
    let classes = classify::classify(module, g0_options());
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
        if classes.form(id) == Some(classify::Form::F) {
            let why = classes.reason.get(&id).map(|r| format!("{:?}", r.cause()));
            note(
                Owner::L3f,
                format!("{} is F ({})", name(), why.unwrap_or_default()),
            );
        }
        if body.values.iter().any(|t| matches!(t, Ty::Vector(_)))
            || body
                .slots
                .iter()
                .chain(body.addresses.iter().map(|a| &a.ty))
                .any(|t| matches!(t, PlaceTy::Value(Ty::Vector(_))))
        {
            note(Owner::L3c, format!("{} holds a vector", name()));
        }
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { .. } | Inst::DescriptorRef { .. } => {
                    note(Owner::L3f, format!("{} takes a code pointer", name()))
                }
                Inst::Read {
                    mode: ReadMode::DescriptorCode | ReadMode::ClosureCode,
                    ..
                } => note(Owner::L3f, format!("{} reads a code pointer", name())),
                Inst::Simd { .. }
                | Inst::SimdTernary { .. }
                | Inst::SimdShuffle { .. }
                | Inst::SimdExtract { .. }
                | Inst::PutLanes { .. } => note(Owner::L3c, format!("{} uses SIMD", name())),
                Inst::Call { call } => match body.calls[call.index()].callee {
                    Callee::Indirect(_) | Callee::PackExport(_) => {
                        note(Owner::L3f, format!("{} calls indirectly", name()))
                    }
                    Callee::Runtime(RtOp::Host(_)) => {
                        note(Owner::L3c, format!("{} uses packets", name()))
                    }
                    Callee::Runtime(op) if is_map(op) => {
                        note(Owner::L3c, format!("{} hashes a map key", name()))
                    }
                    _ => {}
                },
                _ => {}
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
    let live = live(input);
    prescan(input, &live)?;
    let sites = sites(input.module);
    let mut unit = close::Unit::default();
    close::statics(input, sink)?;
    for &f in &live {
        dform::function(input, &sites, f, sink, &mut unit)?;
    }
    close::close(input, sink, &mut unit)?;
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
