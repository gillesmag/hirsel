use super::{
    AddressInfo, Anchor, Arg, Block, BlockId, CallSite, CompactRoot, Edge, Inst, PlaceTy, Step,
    SwitchArm, Terminator, Ty, ValueId,
};
use std::hash::{Hash, Hasher};

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Pools {
    pub values: Vec<ValueId>,
    pub steps: Vec<Step>,
    pub args: Vec<Arg>,
    pub arms: Vec<SwitchArm>,
}

/// One function body. Block 0 is the entry; its parameters are the signature's
/// parameters (a by-address parameter arrives as a pointer value).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Body {
    /// Entry values whose source parameter is an immutable callable. Optional
    /// optimisation information; execution and semantic instance identity ignore it.
    pub callable_parameters: Vec<ValueId>,
    pub values: Vec<Ty>,
    pub slots: Vec<PlaceTy>,
    pub addresses: Vec<AddressInfo>,
    pub blocks: Vec<Block>,
    /// Parallel to `blocks`.
    pub terminators: Vec<Terminator>,
    /// Returns to the dispatcher with the result destination still uninitialized.
    /// Added by returnable lowering after the checked body is assembled.
    #[serde(skip)]
    pub parked_returns: std::collections::BTreeSet<BlockId>,
    pub insts: Vec<Inst>,
    /// Parallel to `insts`; None for generated code (no source line).
    pub inst_anchors: Vec<Option<Anchor>>,
    pub calls: Vec<CallSite>,
    pub edges: Vec<Edge>,
    pub pools: Pools,
    /// The blobs this body roots (MEM-4): each root's type, as a place row, and
    /// the `W` its blob records.
    pub compact_roots: Vec<CompactRoot>,
    /// An authored body's statements and bindings. No engine reads them, and
    /// the normal form, module serialization, equality and hashing omit them.
    #[serde(skip)]
    pub debug: crate::debug_bundle::DebugRows,
}

impl Body {
    fn comparable(&self) -> impl Eq + Hash + '_ {
        let Self {
            callable_parameters,
            values,
            slots,
            addresses,
            blocks,
            terminators,
            parked_returns,
            insts,
            inst_anchors,
            calls,
            edges,
            pools,
            compact_roots,
            debug: _,
        } = self;
        (
            (callable_parameters, values, slots, addresses),
            (blocks, terminators, parked_returns, insts, inst_anchors),
            (calls, edges, pools, compact_roots),
        )
    }
}

impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        self.comparable() == other.comparable()
    }
}

impl Eq for Body {}

impl Hash for Body {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.comparable().hash(state);
    }
}
