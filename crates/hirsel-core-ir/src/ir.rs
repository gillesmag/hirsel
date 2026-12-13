#[cfg(unix)]
pub mod body_frame;
pub mod dominance;
mod flow;
pub mod residue;
pub use crate::static_data::StaticValue;
pub(crate) use flow::scc::{BodyComponents, tarjan_sccs, walk_sccs};
pub(crate) use flow::{for_each_successor, successors, terminator_successors};
mod allocation;
mod body;
mod closed;
mod closure;
#[cfg(test)]
pub(crate) use closure::OWNED_CLOSURE_ROWS;
mod compact_encode;
pub(crate) use closure::ClosureOrder;
pub use closure::{Closure, ClosureHook, ClosureKind, ClosureRow};
pub use compact_encode::{write_compact_debug_rows, write_compact_module};
mod host_op;
mod intern;
mod pointee;
mod stack;
pub use stack::{STACK_LEAF_SLOT_BYTES, frame_slot_bytes, specialize_stack_leaves};
pub(crate) mod runtime_types;
mod simd;
pub use crate::step_contexts::StepFree;
pub use allocation::*;
pub use body::{Body, Pools};
pub use closed::CLOSED;
pub use host_op::{HostOp, host_drop_symbol};
mod signature;
pub use pointee::{CarrierKind, Pointee, PtId, TokenKind};
pub use runtime_types::{
    RtOp, RtParam, RtPtr, RtSig, RtTy, Wait, WriterBuild, WriterCallback, writer_build,
    writer_callback,
};
pub use signature::{Held, Kept, KeptFrom, Loan, Param, Result_, Signature};
pub use simd::{LaneMap, SimdOp, SimdTernaryOp};

use crate::decode::{Debit, DecodeResult};
use hirsel_core_ids::{ContentHash, DefPath};
pub use hirsel_core_layout::{Carried, PtRef, Row, Scalar, Shape, Ty, Vector};
use hirsel_core_layout::{FieldTy, FuncRef, TypeRef};
use std::collections::HashMap;

macro_rules! ids { ($($(#[$doc:meta])* $name:ident),* $(,)?) => {$(
    $(#[$doc])*
    #[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
    pub struct $name(pub u32);
    impl $name {
        pub const fn index(self) -> usize {
            self.0 as usize
        }
    }
)*}; }
ids!(
    ValueId, SlotId, AddressId, BlockId, EdgeId, CallId, FuncId, StaticId, SigId, InstanceId,
    ItemId, TypeId,
);

mod pool;
pub use pool::PoolRange;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PlaceTy {
    Value(Ty),
    Declared(TypeId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Step {
    Deref,
    Field(u32),
    CaseField { case: u32, field: u32 },
    Index(ValueId),
    Element(ValueId),
    Byte(ValueId),
    Seq(SeqWord),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SeqWord {
    Data,
    Len,
    Cap,
}

impl SeqWord {
    pub const fn offset(self) -> u64 {
        match self {
            Self::Data => 0,
            Self::Len => 8,
            Self::Cap => 16,
        }
    }
    pub const fn ty(self, data: PtId) -> Ty {
        match self {
            Self::Data => Ty::Ptr(data),
            Self::Len | Self::Cap => Ty::Scalar(Scalar::U64),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AddressBase {
    Slot(SlotId),
    Value(ValueId),
    Address(AddressId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct AddressInfo {
    pub base: AddressBase,
    pub steps: PoolRange<Step>,
    pub ty: PlaceTy,
}

mod scalar;
pub use scalar::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CopyLen {
    Whole,
    Elements(ValueId),
    Bytes(ValueId),
}

impl CopyLen {
    pub const fn value(self) -> Option<ValueId> {
        match self {
            Self::Whole => None,
            Self::Elements(v) | Self::Bytes(v) => Some(v),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Inst {
    Const {
        result: ValueId,
        bits: u64,
    },
    ReadStatic {
        result: ValueId,
        data: StaticId,
    },
    FunctionRef {
        result: ValueId,
        function: FuncId,
    },
    DescriptorRef {
        result: ValueId,
        function: FuncId,
        identity: StaticId,
        spawn: Option<SpawnTypes>,
    },
    Unary {
        result: ValueId,
        op: UnaryOp,
        operand: ValueId,
        fail: Option<BlockId>,
    },
    Binary {
        result: ValueId,
        op: BinaryOp,
        left: ValueId,
        right: ValueId,
        fail: Option<BlockId>,
    },
    Compare {
        result: ValueId,
        op: CompareOp,
        left: ValueId,
        right: ValueId,
    },
    Convert {
        result: ValueId,
        flag: Option<ValueId>,
        operand: ValueId,
        mode: ConvertMode,
    },
    IntArith {
        result: ValueId,
        flag: Option<ValueId>,
        op: ArithOp,
        mode: ArithMode,
        left: ValueId,
        right: ValueId,
    },
    MulAdd {
        result: ValueId,
        left: ValueId,
        right: ValueId,
        addend: ValueId,
    },
    ScalarUnary {
        result: ValueId,
        op: ScalarUnaryOp,
        operand: ValueId,
    },
    Address {
        address: AddressId,
        fail: Option<BlockId>,
    },
    Read {
        result: ValueId,
        address: AddressId,
        mode: ReadMode,
    },
    Store {
        address: AddressId,
        value: ValueId,
    },
    StorageLive {
        slot: SlotId,
    },
    StorageDead {
        slot: SlotId,
    },
    UpdateMask {
        result: ValueId,
        mask: ValueId,
        field: u32,
        initialized: bool,
    },
    Call {
        call: CallId,
    },
    Pointer {
        result: ValueId,
        address: AddressId,
    },

    Alloc {
        result: ValueId,
        available: ValueId,
        region_entry: Option<ValueId>,
        kind: AllocKind,
        place: AllocPlace,
        charge: ValueId,
        overflow: Option<ValueId>,
        size: AllocSize,
        align: u64,
    },
    Free {
        block: ValueId,
        charge: ValueId,
    },
    FrameAdmit {
        storage: AddressId,
        admitted: ValueId,
        available: ValueId,
        charge: ValueId,
        overflow: Option<ValueId>,
        replace: bool,
    },
    FrameActive {
        storage: AddressId,
        result: ValueId,
    },
    FrameRefund {
        storage: AddressId,
    },
    Copy {
        to: AddressId,
        from: AddressId,
        len: CopyLen,
        transfer: Transfer,
    },
    Grow {
        result: ValueId,
        available: ValueId,
        carrier: AddressId,
        charge: ValueId,
        overflow: Option<ValueId>,
        align: u64,
        capacity: ValueId,
        moved: ValueId,
        refund: ValueId,
    },
    Case {
        result: ValueId,
        address: AddressId,
    },
    SetCase {
        address: AddressId,
        case: u32,
    },
    RegionOpen {
        result: ValueId,
    },
    RegionClose {
        region: ValueId,
    },
    Trim {
        block: ValueId,
        region: ValueId,
        entry: ValueId,
        previous: ValueId,
        charge: ValueId,
    },
    LimitEnter {
        admitted: ValueId,
        available: ValueId,
        bytes: ValueId,
    },
    LimitExit,
    Drop {
        address: AddressId,
        ty: TypeId,
        fail: Option<BlockId>,
    },
    Share {
        to: ValueId,
        node: ValueId,
        kind: Counted,
    },
    Release {
        node: ValueId,
        kind: Counted,
        ty: TypeId,
    },
    TryUnwrap {
        result: ValueId,
        node: ValueId,
        kind: Counted,
    },
    Step {
        fail: Option<BlockId>,
    },
    PromoteFrame {
        carrier: AddressId,
    },
    LayoutConst {
        result: ValueId,
        query: LayoutQuery,
    },
    CompactWidth {
        result: ValueId,
        word: ValueId,
        ty: TypeId,
    },
    Simd {
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
    },
    SimdTernary {
        result: ValueId,
        op: SimdTernaryOp,
        left: ValueId,
        right: ValueId,
        third: ValueId,
    },
    SimdShuffle {
        result: ValueId,
        left: ValueId,
        right: ValueId,
        lanes: LaneMap,
    },
    SimdExtract {
        result: ValueId,
        operand: ValueId,
        index: u8,
    },
    PutLanes {
        to: AddressId,
        vector: ValueId,
        count: ValueId,
    },
    BuiltinUse {
        definition: DefPath,
    },
    LoopIteration,
    Move {
        to: AddressId,
        from: AddressId,
        len: CopyLen,
    },
    Prefetch {
        data: ValueId,
        offset: ValueId,
    },
    StackCheck {
        fail: Option<BlockId>,
    },
    Closure {
        to: AddressId,
        code: ValueId,
        env: ValueId,
    },
    Carrier {
        to: AddressId,
        kind: CarrierKind,
    },
    SeqPush {
        carrier: AddressId,
        from: AddressId,
    },
    SeqPop {
        carrier: AddressId,
        to: AddressId,
    },
    SeqTruncate {
        carrier: AddressId,
        to: ValueId,
        ty: TypeId,
        fail: Option<BlockId>,
    },
    Exchange {
        a: AddressId,
        b: AddressId,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Transfer {
    Plain,
    Move,
    Lend,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum LayoutQuery {
    FieldSize(FieldTy),
    HeldSize(TypeId),
    BlockSize { ty: TypeId, prefix: u64 },
    FrameCapacity(FieldTy),
    Target,
}

pub const ZERO_FILL_MIN: u64 = 1 << 16;

mod raise;
pub use raise::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Callee {
    Direct(FuncId),
    Indirect(ValueId),
    PackExport(ValueId),
    Runtime(RtOp),
    Closure(AddressId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Arg {
    Value(ValueId),
    Address(AddressId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct CallSite {
    pub callee: Callee,
    pub signature: SigId,
    pub args: PoolRange<Arg>,
    pub results: PoolRange<ValueId>,
    pub fail: Option<BlockId>,
    pub cold: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Edge {
    pub target: BlockId,
    pub args: PoolRange<ValueId>,
    pub cold: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SwitchArm {
    pub value: u64,
    pub edge: EdgeId,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Terminator {
    Jump(EdgeId),
    Branch {
        condition: ValueId,
        yes: EdgeId,
        no: EdgeId,
    },
    Switch {
        value: ValueId,
        arms: PoolRange<SwitchArm>,
        otherwise: EdgeId,
    },
    Return(PoolRange<ValueId>),
    Unreachable,
    Raise {
        cause: RaiseCause,
        cleanup: Option<BlockId>,
    },
    Propagate,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Block {
    pub params: PoolRange<ValueId>,
    pub insts: PoolRange<Inst>,
    pub anchor: Option<Anchor>,
    pub decision: bool,
}

// Bodies hold these rows in dense pools. Larger alignment can add padding even
// when adding a field does not grow the row on the current host.
const _: () = {
    assert!(std::mem::size_of::<Inst>() <= 72);
    assert!(std::mem::size_of::<AddressInfo>() <= 24);
    assert!(std::mem::size_of::<Block>() <= 36);
    assert!(std::mem::align_of::<Inst>() <= 8);
    assert!(std::mem::align_of::<AddressInfo>() <= 4);
    assert!(std::mem::align_of::<Block>() <= 4);
};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Anchor {
    pub item: ItemId,
    pub start: u32,
    pub end: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CompactRoot {
    pub ty: TypeId,
    pub width: u8,
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct InstanceKey {
    pub definition: DefPath,
    pub arguments: Vec<TypeId>,
    pub dictionaries: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Identity {
    pub definition: DefPath,
    pub dictionaries: Vec<String>,
    pub closures: Vec<ContentHash>,
}
impl Ord for Identity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Clones of one identity share their definition: compare the rest.
        if std::sync::Arc::ptr_eq(&self.definition.0, &other.definition.0) {
            return (&self.dictionaries, &self.closures)
                .cmp(&(&other.dictionaries, &other.closures));
        }
        self.order_fields().cmp(&other.order_fields())
    }
}

impl PartialOrd for Identity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Identity {
    fn order_fields(&self) -> (&str, &str, &[String], &str, &[String], &[ContentHash]) {
        let path = &self.definition.0;
        (
            &path.package.name,
            &path.package.version,
            &path.modules,
            &path.name,
            &self.dictionaries,
            &self.closures,
        )
    }

    pub fn plain(definition: DefPath) -> Self {
        Self {
            definition,
            dictionaries: vec![],
            closures: vec![],
        }
    }
    pub fn digest(&self) -> ContentHash {
        let definition = self.definition.to_string();
        let counts =
            [self.dictionaries.len() as u64, self.closures.len() as u64].map(u64::to_le_bytes);
        let parts = [definition.as_bytes(), &counts[0], &counts[1]]
            .into_iter()
            .chain(self.dictionaries.iter().map(String::as_bytes))
            .chain(self.closures.iter().map(|c| &c.0[..]));
        ContentHash::of_parts("hirsel.core-symbol.v1", parts)
    }
    pub fn symbol(&self) -> String {
        symbol(self.digest())
    }
}
pub mod called;
mod revision;
pub use revision::*;

#[derive(serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Function {
    pub instance: InstanceId,
    pub signature: SigId,
    pub body: Option<Body>,
    pub versioned: bool,
    #[serde(default)]
    pub cold: bool,
    #[serde(default)]
    pub pack_export: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Static {
    Bytes { align: u32, bytes: Vec<u8> },
    Aggregate { ty: TypeId, value: StaticValue },
    Computed { ty: FieldTy, constant: DefPath },
}

#[derive(serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Module {
    pub format: ModuleFormat,
    pub items: Vec<DefPath>,
    pub types: Vec<Row>,
    pub statics: Vec<Static>,
    pub signatures: Vec<Signature>,
    pub pointees: Vec<Pointee>,
    pub instances: Vec<InstanceKey>,
    pub functions: Vec<Function>,
    pub placement_targets: std::collections::BTreeMap<FuncId, Vec<FuncId>>,
    #[serde(skip)]
    pub external_call_sites: bool,
    #[serde(skip)]
    pub descriptor_revisions: std::collections::BTreeMap<FuncId, RevisionRoot>,
    #[serde(skip)]
    pub law_observation: bool,
    #[serde(skip)]
    pub law_reach: Option<std::sync::Arc<crate::law::Tripwires>>,
    #[serde(skip)]
    pub store_teardown: bool,
    #[serde(skip)]
    pub pack_module: bool,
    #[serde(skip)]
    pub track_pack_owners: bool,
    #[serde(skip)]
    pub coverage: Option<crate::coverage::Scope>,
    #[serde(skip)]
    pub coverage_rebound: Option<std::sync::Arc<crate::coverage::Rebound>>,
    #[serde(skip)]
    pub coverage_moved: crate::coverage::Moved,
    pub code_variants: std::collections::BTreeMap<FuncId, ContentHash>,
    pub step_free: std::collections::BTreeMap<FuncId, StepFree>,
}

mod serialization;
pub use serialization::ModuleFormat;

pub fn writer_lookup_anchors() -> [Kept; 2] {
    [
        Kept {
            into: Held::Result,
            ..writer_input_anchor()
        },
        writer_input_anchor(),
    ]
}

pub fn writer_input_anchor() -> Kept {
    Kept {
        into: Held::Input(0),
        from: KeptFrom::Region(1),
        fields: vec![],
    }
}
