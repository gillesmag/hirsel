//! PROG-10 normal form for checked instance modules.

use crate::decode::{Debit, DecodeError, DecodeResult};
use crate::source::SourcePositions;
use crate::*;
use hirsel_core_ids::{ContentHash, DefPath, ItemPath, PackageId};
use hirsel_core_layout::{
    Case, Field, FieldTy, FuncRef, Handle, RefVisit, Repr, SigRef, TypeRef, Width,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        bytes.push(value as u8 | 128);
        value >>= 7;
    }
    bytes.push(value as u8);
}

pub fn encode_identity(identity: &Identity) -> Vec<u8> {
    let empty = Module::default();
    let mut order = ModuleOrder::new(&empty);
    let mut out = Write::module(&mut order);
    identity.write(&mut out);
    out.bytes
}

// Closure identities hash rows followed by their referenced signatures and pointees.
pub(crate) fn closure_hash(
    rows: &[ClosureRow],
    signatures: &[Signature],
    pointees: &[Pointee],
) -> ContentHash {
    let empty = Module::default();
    let mut order = ModuleOrder::new(&empty);
    let mut out = Write::module(&mut order);
    wire::encode_closure(rows, signatures, pointees, &mut out);
    ContentHash::of_parts(crate::static_data::SCALAR_CLOSURE_DOMAIN, [&out.bytes[..]])
}

pub const VERSION: u16 = 8;
pub const BODY_HASH_DOMAIN: &str = "hirsel.code-body.v8";
pub const ANNEX_HASH_DOMAIN: &str = "hirsel.code-annex.v9";
const ANNEX_MAGIC: &[u8] = b"HIRANNEX\0\x09\x00";
const SIGNATURE_DOMAIN: &str = "hirsel.code-signature.v3";

mod plan;
pub use plan::{FastReach, RetainedReach};
mod results;
use results::results;
mod charge;
pub(crate) mod retained;
pub use retained::{
    RetainedSites, encode_shared_callable, encode_with_root_annex, hash_shared_callable,
};
pub use retained::{assembly_module, prepare_retained_assembly, retain, retained_annex};
mod annex;
pub(crate) mod wire;
use annex::annex_in_order;
pub use annex::{Annex, EntryParameter, ExportDeclaration, Site};
use charge::{PlanMeter, reserve};
pub(crate) use charge::{charge_identity, charge_shape};
use wire::{Read, StreamSink, Tagged, Wire, Write};

const BODY_MAGIC: &[u8] = &{
    let mut header = *b"HIRBODY\0\0\0";
    let [lo, hi] = VERSION.to_le_bytes();
    header[8] = lo;
    header[9] = hi;
    header
};

/// An operation tag in the normal form consumed by both native engines.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum EngineTag {
    Instruction(u8),
    Runtime(u8),
    Host(u8),
    Flow(u8),
    Terminator(u8),
}

impl EngineTag {
    pub fn is_defined(self) -> bool {
        match self {
            Self::Instruction(tag) => Inst::defines_tag(tag),
            Self::Runtime(tag) => RtOp::defines_tag(tag),
            Self::Host(tag) => HostOp::defines_tag(tag),
            Self::Flow(tag) => hirsel_core_layout::flow::Op::defines_tag(tag),
            Self::Terminator(tag) => Terminator::defines_tag(tag),
        }
    }
}

/// The frozen normal-form tag for an instruction.
pub fn instruction_tag(instruction: &Inst) -> u8 {
    instruction.tag()
}

/// The frozen normal-form tag for a terminator.
pub fn terminator_tag(terminator: &Terminator) -> u8 {
    terminator.tag()
}

/// The frozen normal-form tag for an engine runtime operation.
pub fn runtime_tag(operation: &RtOp) -> u8 {
    operation.tag()
}

/// The frozen normal-form tag inside an engine's host operation.
pub fn host_tag(operation: &HostOp) -> u8 {
    operation.tag()
}

/// The frozen normal-form tag inside an engine's flow operation.
pub fn flow_tag(operation: &hirsel_core_layout::flow::Op) -> u8 {
    operation.tag()
}

/// Fingerprint the closed ABI signature, independent of type row numbering.
pub use results::abi_signature;
pub fn signature(module: &Module, function: FuncId) -> ContentHash {
    let id = module.functions[function.index()].signature;
    abi_signature(module, &module.signatures[id.index()])
}

/// The canonical body and the function rows its code reaches outside the unit.
pub struct EncodedBody {
    pub bytes: Vec<u8>,
    /// Original function IDs in normal-form order.
    pub slots: Vec<Slot>,
    /// Descriptors of item roots referenced by retained code.
    pub described: Vec<Identity>,
    /// The computed constants the body reads, its constant slots, in number
    /// order (PROG-10): each is bound to its value, after the function slots.
    pub constants: Vec<DefPath>,
    original_functions: Vec<usize>,
}

/// One implementation dependency, in first-use order.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Slot {
    External(FuncId),
    Builtin(DefPath),
}

impl Slot {
    /// Resolve a canonical slot to the full instance identity used by the linker.
    pub fn identity(&self, module: &Module) -> Identity {
        match self {
            Self::External(function) => {
                module.identity(module.functions[function.index()].instance)
            }
            Self::Builtin(definition) => Identity::plain(definition.clone()),
        }
    }
}

impl EncodedBody {
    pub fn hash(&self) -> ContentHash {
        ContentHash::of_parts(BODY_HASH_DOMAIN, [self.bytes.as_slice()])
    }
}

#[derive(Default)]
struct Numbers {
    order: Vec<usize>,
    by_row: Vec<Option<u32>>,
}

impl Numbers {
    fn number(&mut self, row: usize) -> (u32, bool) {
        self.number_metered(row, None)
    }

    fn number_metered(&mut self, row: usize, meter: Option<&PlanMeter<'_>>) -> (u32, bool) {
        if row >= self.by_row.len() {
            let additional = row + 1 - self.by_row.len();
            if !reserve(meter, &mut self.by_row, additional) {
                return (0, false);
            }
            self.by_row.resize(row + 1, None);
        }
        let next = self.order.len() as u32;
        match self.by_row[row] {
            Some(number) => (number, false),
            None => {
                if !reserve(meter, &mut self.order, 1) {
                    return (0, false);
                }
                self.order.push(row);
                self.by_row[row] = Some(next);
                (next, true)
            }
        }
    }

    fn is_canonical(&self, len: usize) -> bool {
        self.order.iter().copied().eq(0..len)
    }

    fn get(&self, row: usize) -> u32 {
        self.by_row[row].expect("checked reference has a canonical definition")
    }
}

#[derive(Clone, Copy)]
enum GlobalRow {
    Type,
    Signature,
    Pointee,
    Static,
    Instance,
}

#[derive(Clone, Copy)]
enum LocalRow {
    Slot,
    Address,
    Call,
    Edge,
}

struct ModuleOrder<'m> {
    module: &'m Module,
    meter: Option<&'m PlanMeter<'m>>,
    types: Numbers,
    signatures: Numbers,
    pointees: Numbers,
    statics: Numbers,
    instances: Numbers,
    functions: Numbers,
    live_functions: Vec<bool>,
    declarations: Numbers,
    planning: bool,
    metadata: bool,
    layouts: Numbers,
    slots: Vec<Slot>,
    constant_slots: Vec<&'m DefPath>,
    seen_slots: BTreeSet<Slot>,
    described: BTreeSet<Identity>,
    closure_hashes: BTreeMap<(TypeId, u8), ContentHash>,
    canonical_locals: bool,
}

impl<'m> ModuleOrder<'m> {
    fn new(module: &'m Module) -> Self {
        Self::metered(module, None)
    }

    fn metered(module: &'m Module, meter: Option<&'m PlanMeter<'m>>) -> Self {
        let mut live_functions = Vec::new();
        if meter.is_none_or(|meter| {
            meter
                .paid_by(&meter.live, |live| {
                    live.reserve(&mut live_functions, module.functions.len())
                })
                .is_some()
        }) {
            live_functions.resize(module.functions.len(), false);
        }
        Self {
            module,
            meter,
            types: Numbers::default(),
            signatures: Numbers::default(),
            pointees: Numbers::default(),
            statics: Numbers::default(),
            instances: Numbers::default(),
            functions: Numbers::default(),
            live_functions,
            declarations: Numbers::default(),
            planning: false,
            metadata: false,
            layouts: Numbers::default(),
            slots: Vec::new(),
            constant_slots: Vec::new(),
            seen_slots: BTreeSet::new(),
            described: BTreeSet::new(),
            closure_hashes: BTreeMap::new(),
            canonical_locals: true,
        }
    }

    fn table(&mut self, row: GlobalRow) -> &mut Numbers {
        match row {
            GlobalRow::Type => &mut self.types,
            GlobalRow::Signature => &mut self.signatures,
            GlobalRow::Pointee => &mut self.pointees,
            GlobalRow::Static => &mut self.statics,
            GlobalRow::Instance => &mut self.instances,
        }
    }

    fn closure_hash(&mut self, ty: TypeId, kind: ClosureKind) -> ContentHash {
        *self
            .closure_hashes
            .entry((ty, kind.index() as u8))
            .or_insert_with(|| self.module.closure_with_kind(ty, kind).hash)
    }

    fn row(&mut self, kind: GlobalRow, row: usize) -> u32 {
        if self.planning && !self.metadata && matches!(kind, GlobalRow::Type) {
            self.retain_layout(row);
        }
        let meter = self.meter;
        let (number, fresh) = self.table(kind).number_metered(row, meter);
        if fresh && self.planning {
            if let Some(meter) = meter {
                meter.descend(|| self.write_row(kind, row));
            } else {
                self.write_row(kind, row);
            }
        }
        number
    }

    fn retain_layout(&mut self, root: usize) {
        let meter = self.meter;
        let mut pending = Vec::new();
        if reserve(meter, &mut pending, 1) {
            pending.push(root);
        }
        while let Some(row) = pending.pop() {
            if !self.layouts.number_metered(row, meter).1 {
                continue;
            }
            let original = &self.module.types[row];
            if meter.is_some_and(|meter| {
                meter
                    .do_with(|budget| charge_shape(original, budget))
                    .is_none()
            }) {
                break;
            }
            struct Visit<'a> {
                module: &'a Module,
                meter: Option<&'a PlanMeter<'a>>,
                pending: &'a mut Vec<usize>,
            }
            impl RefVisit for Visit<'_> {
                fn ty(&mut self, ty: TypeRef) {
                    if reserve(self.meter, self.pending, 1) {
                        self.pending.push(ty.index());
                    }
                }
                fn sig(&mut self, sig: SigRef) {
                    let s = &self.module.signatures[sig.index()];
                    for param in &s.params {
                        match *param {
                            Param::Value(Ty::Ptr(pt)) => self.pointee(pt),
                            Param::Address {
                                place: PlaceTy::Declared(ty),
                                ..
                            } => self.ty(TypeRef(ty.0)),
                            Param::Address {
                                place: PlaceTy::Value(Ty::Ptr(pt)),
                                ..
                            } => self.pointee(pt),
                            _ => {}
                        }
                    }
                    for &res in &s.results {
                        if let Ty::Ptr(pt) = res {
                            self.pointee(pt);
                        }
                    }
                    if let Some(dest) = s.dest {
                        self.ty(TypeRef(dest.0));
                    }
                }
                fn pointee(&mut self, pt: PtRef) {
                    self.module.pointees[pt.index()].for_each_ref(self);
                }
            }
            original.for_each_ref(&mut Visit {
                module: self.module,
                meter,
                pending: &mut pending,
            });
        }
    }

    fn write_row(&mut self, kind: GlobalRow, row: usize) {
        let mut out = Write::module(self);
        write_global_row(&mut out, kind, row);
    }

    fn function(&mut self, row: usize) -> u32 {
        if self.planning
            && let Some(live) = self.live_functions.get_mut(row)
        {
            *live = true;
        }
        self.functions.number_metered(row, self.meter).0
    }

    fn builtin_slot(&mut self, definition: &DefPath) {
        let meter = self.meter;
        // The slot's own identity, kept with the slots if it is new.
        let identity = meter.map(|meter| meter.slots.scratch());
        if let (Some(meter), Some(identity)) = (meter, &identity)
            && meter
                .paid_by(identity, |identity| {
                    charge_identity(definition, &[], identity)
                })
                .is_none()
        {
            return;
        }
        let slot = Slot::Builtin(definition.clone());
        if self.seen_slots.contains(&slot) {
            return;
        }
        if meter.is_some_and(|meter| {
            meter
                .do_with(|budget| {
                    budget.charge_slots(1)?;
                    charge_identity(definition, &[], budget)?;
                    // A insertion may create a leaf and split an ancestor.
                    budget.allocation::<Slot>(24)?;
                    budget.charge_bytes(256)
                })
                .is_none()
                || meter
                    .paid_by(&meter.slots, |slots| slots.reserve(&mut self.slots, 1))
                    .is_none()
        }) {
            return;
        }
        self.seen_slots.insert(slot.clone());
        self.slots.push(slot);
        if let (Some(meter), Some(identity)) = (meter, identity) {
            meter.slots.absorb(identity);
        }
    }
}

struct BodyOrder<'m> {
    body: &'m Body,
    blocks: Numbers,
    values: Numbers,
    slots: Numbers,
    addresses: Numbers,
    calls: Numbers,
    edges: Numbers,
}

impl<'m> BodyOrder<'m> {
    fn metered(body: &'m Body, meter: Option<&PlanMeter<'_>>) -> Self {
        let mut blocks = Numbers::default();
        let mut values = Numbers::default();
        let mut pending = Vec::new();
        if reserve(meter, &mut pending, 1) {
            pending.push(BlockId(0));
        }
        while let Some(id) = pending.pop() {
            let (_, fresh) = blocks.number_metered(id.index(), meter);
            if !fresh {
                continue;
            }
            let block = &body.blocks[id.index()];
            for &parameter in block.params.get(&body.pools.values).unwrap() {
                values.number_metered(parameter.index(), meter);
            }
            for inst in block.insts.get(&body.insts).unwrap() {
                for result in results(inst, body) {
                    values.number_metered(result.index(), meter);
                }
            }
            let before = pending.len();
            crate::ir::for_each_successor(body, id.index(), |next| {
                if reserve(meter, &mut pending, 1) {
                    pending.push(next);
                }
            });
            pending[before..].reverse();
        }
        Self {
            body,
            blocks,
            values,
            slots: Numbers::default(),
            addresses: Numbers::default(),
            calls: Numbers::default(),
            edges: Numbers::default(),
        }
    }

    fn table(&mut self, row: LocalRow) -> &mut Numbers {
        match row {
            LocalRow::Slot => &mut self.slots,
            LocalRow::Address => &mut self.addresses,
            LocalRow::Call => &mut self.calls,
            LocalRow::Edge => &mut self.edges,
        }
    }
}

/// Sites and optimisation hints for a defined function, in body order.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FunctionAnnex {
    pub instructions: Vec<Option<Site>>,
    pub terminators: Vec<Option<Site>>,
    /// By block, whether its terminator is a source decision (`Block::decision`).
    pub decisions: Vec<bool>,
    pub cold_calls: Vec<bool>,
    pub cold_edges: Vec<bool>,
    pub callable_parameters: Vec<u32>,
}

/// Encode an instance's checked IR, keeping source and optimisation data out.
pub fn encode(module: &Module, root: FuncId) -> EncodedBody {
    encode_with_orders(module, root, |_| {})
}

/// Encode an instance's checked IR and collect its annex in the same numbering.
pub fn encode_with_annex(
    module: &Module,
    root: FuncId,
    sources: &SourcePositions<'_>,
) -> (EncodedBody, Annex) {
    let mut annex = Vec::new();
    let body = encode_with_orders(module, root, |order| {
        annex.push(order.map(|order| function_annex(module, &order, sources)));
    });
    (body, Annex(annex, None, None, None))
}

/// Prepare the canonical module and its diagnostic data for assembly.
pub fn prepare_assembly(
    module: &Module,
    root: FuncId,
    sources: &SourcePositions<'_>,
) -> (EncodedBody, Annex, Module) {
    let (body, annex) = encode_with_annex(module, root, sources);
    let module = assembly_module(&body.bytes);
    (body, annex, module)
}

fn write_global_row(out: &mut Write<'_, '_, '_>, kind: GlobalRow, row: usize) {
    let module = out.module.module;
    match kind {
        GlobalRow::Type => module.types[row].write(out),
        GlobalRow::Signature => module.signatures[row].write(out),
        GlobalRow::Pointee => module.pointees[row].write(out),
        GlobalRow::Static => out.static_data(&module.statics[row]),
        GlobalRow::Instance => module.instances[row].write(out),
    }
}

fn write_body_into<'m>(
    out: &mut Write<'_, 'm, 'm>,
    bodies: &mut [Option<BodyOrder<'m>>],
    mut collect: impl FnMut(&mut Option<BodyOrder<'m>>, Option<BodyOrder<'m>>),
) {
    out.raw(BODY_MAGIC);
    for kind in [
        GlobalRow::Type,
        GlobalRow::Signature,
        GlobalRow::Pointee,
        GlobalRow::Static,
        GlobalRow::Instance,
    ] {
        let len = out.module.table(kind).order.len();
        out.count(len);
        for i in 0..len {
            let row = out.module.table(kind).order[i];
            write_global_row(out, kind, row);
        }
    }
    out.count(bodies.len());
    for (index, slot) in bodies.iter_mut().enumerate() {
        let row = out.module.functions.order[index];
        let body = slot.take();
        let body = write_function_into(out, row, body);
        collect(slot, body);
    }
}

fn encode_with_orders<'m>(
    module: &'m Module,
    root: FuncId,
    mut collect: impl FnMut(Option<BodyOrder<'m>>),
) -> EncodedBody {
    let mut bodies = Vec::new();
    let mut order = plan::plan_metered(module, root, None, |_, body| bodies.push(body));
    // The planner appends signature-only declarations after visiting live rows.
    bodies.resize_with(order.functions.order.len(), || None);
    let bytes = {
        let mut out = Write::module(&mut order);
        write_body_into(&mut out, &mut bodies, |_, body| collect(body));
        out.bytes
    };
    let mut slots: Vec<_> = order.external_functions().map(Slot::External).collect();
    slots.append(&mut order.slots);
    EncodedBody {
        bytes,
        slots,
        described: order.described.into_iter().collect(),
        constants: order.constant_slots.into_iter().cloned().collect(),
        original_functions: order.functions.order,
    }
}

fn stream_body_hash(module: &Module, root: FuncId) -> (ContentHash, Vec<Slot>) {
    let mut bodies = Vec::new();
    let mut order = plan::plan_metered(module, root, None, |_, body| bodies.push(body));
    bodies.resize_with(order.functions.order.len(), || None);
    let len = {
        let mut out = Write::with_sink(&mut order, StreamSink::Count(0));
        write_body_into(&mut out, &mut bodies, |slot, body| *slot = body);
        match out.sink {
            Some(StreamSink::Count(len)) => len,
            _ => unreachable!("count sink"),
        }
    };
    let hash = ContentHash::of_stream(BODY_HASH_DOMAIN, len, |writer| {
        let mut out = Write::with_sink(&mut order, StreamSink::Writer(writer));
        write_body_into(&mut out, &mut bodies, |_, _| {});
        Ok(())
    })
    .expect("counted normal body stream length matches");
    let mut slots: Vec<_> = order.external_functions().map(Slot::External).collect();
    slots.append(&mut order.slots);
    (hash, slots)
}

fn planned_closure(
    module: &Module,
    ty: TypeId,
    meter: Option<&PlanMeter<'_>>,
) -> Option<ContentHash> {
    match meter {
        None => Some(module.closure(ty).hash),
        Some(meter) => {
            meter.do_with(|budget| metered_closure_hash(module, ty, ClosureKind::Full, budget))
        }
    }
}

mod closure_hash;
use closure_hash::metered_closure_hash;

fn write_function<'m>(
    order: &mut ModuleOrder<'m>,
    row: usize,
    body_order: Option<BodyOrder<'m>>,
) -> (Vec<u8>, Option<BodyOrder<'m>>) {
    let mut out = Write::module(order);
    let local = write_function_into(&mut out, row, body_order);
    (out.bytes, local)
}

fn write_function_into<'m>(
    out: &mut Write<'_, 'm, 'm>,
    row: usize,
    body_order: Option<BodyOrder<'m>>,
) -> Option<BodyOrder<'m>> {
    let module = out.module.module;
    let function = &module.functions[row];
    function.instance.write(out);
    function.signature.write(out);
    // Bit 0 marks a live versioned row, bit 1 a cold one (LANG-8).
    (u8::from(out.module.live_functions[row] && function.versioned)
        | u8::from(function.cold) << 1
        | u8::from(function.pack_export) << 2)
        .write(out);
    body_order.is_some().write(out);
    let body_order = body_order?;
    let body = body_order.body;
    out.local = Some(body_order);
    let mut blocks = Vec::new();
    if reserve(
        out.module.meter,
        &mut blocks,
        out.local().blocks.order.len(),
    ) {
        blocks.extend_from_slice(&out.local().blocks.order);
    }
    out.count(blocks.len());
    for block in blocks {
        let block_row = &body.blocks[block];
        block_row.params.write(out);
        let insts = block_row.insts.get(&body.insts).unwrap();
        out.count(insts.len());
        for inst in insts {
            match *inst {
                Inst::BuiltinUse { ref definition }
                    if !out.module.planning || out.module.meter.is_some() =>
                {
                    out.module.builtin_slot(definition);
                }
                Inst::DescriptorRef { function, .. }
                    if !out.module.planning
                        && let RevisionRoot::Item(identity) = module.revision_root(function) =>
                {
                    out.module.described.insert(identity);
                }
                _ => {}
            }
            if out
                .module
                .meter
                .is_some_and(|meter| meter.do_with(|b| b.check()).is_none())
            {
                break;
            }
            inst.write(out);
        }
        body.terminators[block].write(out);
    }
    if !out.module.planning {
        let mut roots = body.compact_roots.clone();
        roots.sort_by_key(|root| (out.module.types.get(root.ty.index()), root.width));
        roots.dedup();
        roots.write(out);
    }
    let local = out.local();
    if out.module.planning {
        let canonical = local.blocks.is_canonical(body.blocks.len())
            && local.values.is_canonical(body.values.len())
            && local.slots.is_canonical(body.slots.len())
            && local.addresses.is_canonical(body.addresses.len())
            && local.calls.is_canonical(body.calls.len())
            && local.edges.is_canonical(body.edges.len());
        out.module.canonical_locals &= canonical;
    }
    let values = out.local().values.order.len();
    out.count(values);
    for i in 0..values {
        body.values[out.local().values.order[i]].write(out);
    }
    if !out.module.planning {
        use LocalRow::{Address, Call, Edge, Slot};
        for kind in [Slot, Address, Call, Edge] {
            let len = out.local_mut().table(kind).order.len();
            out.count(len);
            for i in 0..len {
                let row = out.local_mut().table(kind).order[i];
                out.write_local_row(kind, row);
            }
        }
    }
    out.local.take()
}

fn function_annex(
    module: &Module,
    order: &BodyOrder<'_>,
    sources: &SourcePositions<'_>,
) -> FunctionAnnex {
    annex_in_order(
        module,
        order.body,
        order.blocks.order.iter().copied(),
        |value| order.values.get(value),
        order.calls.order.iter().copied(),
        order.edges.order.iter().copied(),
        sources,
    )
}

/// Canonical function 0 and its dependencies. The annex supplies source positions and hints.
#[derive(Clone)]
pub struct DecodedBody {
    pub module: Module,
    pub slots: Vec<Slot>,
    /// The computed constant each constant slot names, in slot order.
    pub constant_slots: Vec<DefPath>,
    closures: Vec<Vec<ContentHash>>,
    abi_closures: Vec<Option<ContentHash>>,
    signatures: Vec<Option<ContentHash>>,
}

impl DecodedBody {
    /// The function's canonical identity. The closure hashes have already
    /// been checked during the decode.
    pub fn identity(&self, function: FuncId, budget: &Debit<'_>) -> DecodeResult<Identity> {
        let row = self
            .module
            .functions
            .get(function.index())
            .ok_or(DecodeError::Malformed("function outside normal form table"))?
            .instance
            .index();
        let key = &self.module.instances[row];
        charge_identity(&key.definition, &key.dictionaries, budget)?;
        budget.allocation::<ContentHash>(self.closures[row].len())?;
        Ok(Identity {
            definition: key.definition.clone(),
            dictionaries: key.dictionaries.clone(),
            closures: self.closures[row].clone(),
        })
    }

    /// Resolve the retained slot in its canonical order.
    pub fn slot_identity(&self, slot: usize, budget: &Debit<'_>) -> DecodeResult<Identity> {
        match self.slots.get(slot) {
            Some(Slot::External(function)) => self.identity(*function, budget),
            Some(Slot::Builtin(definition)) => {
                charge_identity(definition, &[], budget)?;
                Ok(Identity::plain(definition.clone()))
            }
            None => Err(DecodeError::Malformed("slot outside normal form table")),
        }
    }

    pub fn signature(&mut self, function: FuncId, budget: &Debit<'_>) -> DecodeResult<ContentHash> {
        let id = self
            .module
            .functions
            .get(function.index())
            .ok_or(DecodeError::Malformed("function outside normal form table"))?
            .signature
            .index();
        if self.signatures.is_empty() {
            budget.reserve(&mut self.signatures, self.module.signatures.len())?;
            self.signatures.resize(self.module.signatures.len(), None);
        }
        if let Some(hash) = self.signatures[id] {
            budget.check()?;
            return Ok(hash);
        }
        let mut types = Vec::new();
        {
            struct SigTypes<'a> {
                module: &'a Module,
                types: &'a mut Vec<TypeId>,
            }
            impl RefVisit for SigTypes<'_> {
                fn ty(&mut self, ty: TypeRef) {
                    self.types.push(TypeId(ty.0));
                }
                fn sig(&mut self, sig: SigRef) {
                    let s = &self.module.signatures[sig.index()];
                    for param in &s.params {
                        match *param {
                            Param::Value(Ty::Ptr(pt)) => self.pointee(pt),
                            Param::Address {
                                place: PlaceTy::Declared(ty),
                                ..
                            } => self.ty(TypeRef(ty.0)),
                            Param::Address {
                                place: PlaceTy::Value(Ty::Ptr(pt)),
                                ..
                            } => self.pointee(pt),
                            _ => {}
                        }
                    }
                    for &res in &s.results {
                        if let Ty::Ptr(pt) = res {
                            self.pointee(pt);
                        }
                    }
                    if let Some(dest) = s.dest {
                        self.ty(TypeRef(dest.0));
                    }
                }
                fn pointee(&mut self, pt: PtRef) {
                    self.module.pointees[pt.index()].for_each_ref(self);
                }
            }
            let mut visit = SigTypes {
                module: &self.module,
                types: &mut types,
            };
            visit.sig(SigRef(id as u32));
        }
        for ty in types {
            cached_closure_hash(
                &self.module,
                ty,
                ClosureKind::Abi,
                &mut self.abi_closures,
                budget,
            )?;
        }
        let signature = &self.module.signatures[id];
        let meter = PlanMeter::new(budget);
        let bytes = {
            let mut order = ModuleOrder::metered(&self.module, Some(&meter));
            let mut out = Write::module(&mut order);
            out.abi = true;
            out.abi_closures = Some(&self.abi_closures);
            signature.write(&mut out);
            out.bytes
        };
        meter.settle()?;
        let hash = ContentHash::of_parts(SIGNATURE_DOMAIN, [&bytes[..]]);
        self.signatures[id] = Some(hash);
        Ok(hash)
    }
}

fn cached_closure_hash(
    module: &Module,
    ty: TypeId,
    kind: ClosureKind,
    cached: &mut Vec<Option<ContentHash>>,
    budget: &Debit<'_>,
) -> DecodeResult<ContentHash> {
    if cached.is_empty() {
        budget.reserve(cached, module.types.len())?;
        cached.resize(module.types.len(), None);
    }
    let slot = &mut cached[ty.index()];
    if let Some(hash) = *slot {
        budget.check()?;
        return Ok(hash);
    }
    let hash = metered_closure_hash(module, ty, kind, budget)?;
    *slot = Some(hash);
    Ok(hash)
}

mod packed;
pub use packed::{PACK_MAGIC, PackedClosure, PackedClosureBuilder};
mod row_pool;
use row_pool::decode_payload;
pub use row_pool::{RowPool, decode_with_rows};

pub fn decode(bytes: &[u8], budget: &Debit<'_>) -> DecodeResult<DecodedBody> {
    decode_impl(bytes, budget, None)
}

fn decode_impl<'b>(
    bytes: &[u8],
    budget: &Debit<'b>,
    rows: Option<&mut RowPool<'b>>,
) -> DecodeResult<DecodedBody> {
    let (module, closures) = decode_payload(bytes, budget, rows)?;
    let malformed = || DecodeError::Malformed("noncanonical body");
    results::validate_definitions(&module, budget)?;
    // The plan is freed here but for its live-function bitmap and builtin
    // slots, whose payers outlive it.
    let meter = PlanMeter::new(budget);
    let (canonical, live_functions, builtins, constant_slots) = {
        let plan = plan::plan_metered(&module, FuncId(0), Some(&meter), |_, _| {});
        let canonical = plan.canonical_locals
            && plan.functions.is_canonical(module.functions.len())
            && plan.types.is_canonical(module.types.len())
            && plan.signatures.is_canonical(module.signatures.len())
            && plan.pointees.is_canonical(module.pointees.len())
            && plan.instances.is_canonical(module.instances.len())
            && plan.statics.is_canonical(module.statics.len());
        (
            canonical,
            plan.live_functions,
            plan.slots,
            plan.constant_slots
                .into_iter()
                .cloned()
                .collect::<Vec<DefPath>>(),
        )
    };
    let (_live, kept_slots) = meter.finish()?;
    budget.charge_slots(constant_slots.len())?;
    if !canonical {
        return Err(malformed());
    }
    let externals = budget.scratch();
    let mut external_slots = Vec::new();
    for (row, function) in module.functions.iter().enumerate() {
        if !live_functions[row] && function.versioned {
            return Err(malformed());
        }
        if let Some(body) = &function.body
            && (!live_functions[row]
                || !body
                    .compact_roots
                    .windows(2)
                    .all(|roots| (roots[0].ty, roots[0].width) < (roots[1].ty, roots[1].width)))
        {
            return Err(malformed());
        }
        if live_functions[row] && function.body.is_none() {
            budget.charge_slots(1)?;
            externals.reserve(&mut external_slots, 1)?;
            external_slots.push(Slot::External(FuncId(row as u32)));
        }
    }
    let mut slots = builtins;
    let builtin_count = slots.len();
    kept_slots.reserve(&mut slots, external_slots.len())?;
    slots.append(&mut external_slots);
    slots.rotate_left(builtin_count);
    budget.absorb(kept_slots);
    let hashed = budget.scratch();
    let mut closure_hashes: Vec<[Option<ContentHash>; 4]> = Vec::new();
    for (key, hashes) in module.instances.iter().zip(&closures) {
        for (arg_idx, (&ty, &hash)) in key.arguments.iter().zip(hashes).enumerate() {
            let kind = module.instance_arg_closure_kind(key, arg_idx);
            if closure_hashes.is_empty() {
                hashed.reserve(&mut closure_hashes, module.types.len())?;
                closure_hashes.resize(module.types.len(), [None; 4]);
            }
            let slot = &mut closure_hashes[ty.index()][kind.index()];
            let computed = match *slot {
                Some(h) => {
                    hashed.check()?;
                    h
                }
                None => {
                    let h = metered_closure_hash(&module, ty, kind, &hashed)?;
                    *slot = Some(h);
                    h
                }
            };
            if computed != hash {
                return Err(malformed());
            }
        }
    }
    budget.check()?;
    Ok(DecodedBody {
        module,
        slots,
        constant_slots,
        closures,
        abi_closures: Vec::new(),
        signatures: Vec::new(),
    })
}

#[cfg(test)]
mod tests;
