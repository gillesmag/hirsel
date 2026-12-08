//! The capture rewrite (`docs/capture-build.md`): the CoreIR pass of a capture
//! build. Every body keeps a capture frame in its own activation: a site
//! word, a parent link, a home for every name live across one of its sites,
//! and its slots at fixed offsets. Before a site the body stores the site's
//! instruction index and the names live across it, so the capture runtime
//! reads a suspended task's frames off the chain the bodies link.
//!
//! The rewrite is write-only. It adds no block, no edge and no `step`, and
//! nothing a body computes reads a home back: the native stack still drives
//! the run. An ordinary or recording build never calls it.
//!
//! [`layout`] is the one definition of where a frame keeps what. It reads the
//! module before the rewrite, and the rewrite and a unit image's writer both
//! call it; a site is named by its instruction index in that module.

use crate::extent::operands;
use crate::liveness::{has, live_after};
use crate::{
    AddressBase, AddressId, AddressInfo, Arg, BlockId, Body, CallId, CallSite, Callee, FuncId,
    Function, Inst, InstanceId, InstanceKey, Module, Param, PlaceTy, PoolRange, RtOp, Scalar,
    SigId, Signature, SlotId, Step, Terminator, Ty, TypeId, ValueId,
};
use hirsel_core_ids::DefPath;
use std::collections::{BTreeMap, BTreeSet};

/// What a capture build appends to its object keys and to its program facts
/// key. No other build's key holds it.
pub const KEY_TAG: &str = "hirsel.capture.v1";
/// Links a frame to the running task's chain: `u8 (context, frame)`, the
/// form of every declared function. It writes the frame's parent link.
pub const ENTER: &str = "hirsel_capture_enter";
/// Unlinks a frame: the task's chain becomes the frame's parent link.
pub const LEAVE: &str = "hirsel_capture_leave";
/// The entry a capture build's start code calls in place of the replay entry.
pub const ANCHORS: &str = "hirsel_capture_anchors";

/// The byte offset of a frame's site word: the instruction index of the site
/// the activation last reached.
pub const SITE_WORD: u64 = 0;
const HOMES: u64 = 16;

const ENTER_PATH: &str = "capture.enter";
const LEAVE_PATH: &str = "capture.leave";

/// A value or a materialized address of a body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Name {
    Value(ValueId),
    Address(AddressId),
}

/// Where a body's capture frame keeps what, in bytes from the frame's start.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Frame {
    /// The frame's size, a multiple of 8. The frame is aligned to 8.
    pub size: u64,
    /// The home of each value live across some site. A value's bytes start
    /// at its home, which is 8-aligned; a vector takes its own size.
    pub values: BTreeMap<ValueId, u64>,
    /// The home of each address live across some site: the place's pointer.
    pub addresses: BTreeMap<AddressId, u64>,
    /// Where each slot is laid out. None for a slot whose layout is not
    /// fixed or is aligned above 8: it stays in the engine's frame, and the
    /// frame holds none of its bytes.
    pub slots: Vec<Option<u64>>,
    /// The names live across each site, by the site's instruction index:
    /// what the homes hold when the frame's site word names it.
    pub sites: BTreeMap<u32, Vec<Name>>,
}

/// Whether instruction `k` opens a handler block: `rt.isolate_catch` must
/// stay first in its block, and no task is suspended at it.
fn opens_handler(body: &Body, k: usize) -> bool {
    matches!(body.insts[k], Inst::Call { call }
        if body.calls[call.index()].callee == Callee::Runtime(RtOp::IsolateCatch))
}

/// A body's sites: every call and every `step`, by instruction index. The
/// catch that opens a handler is not one.
pub fn sites(body: &Body) -> BTreeSet<usize> {
    (0..body.insts.len())
        .filter(|&k| match body.insts[k] {
            Inst::Call { .. } => !opens_handler(body, k),
            Inst::Step { .. } => true,
            _ => false,
        })
        .collect()
}

fn frame(module: &Module, recipes: &[hirsel_core_layout::RecipeRow], body: &Body) -> Frame {
    let values = body.values.len();
    let mut at_sites = BTreeMap::new();
    let mut kept = BTreeSet::new();
    for (k, live) in live_after(body, &sites(body)) {
        // What is live after a site and was defined before it.
        let (_, defined) = operands(body, &body.insts[k]);
        let names: Vec<usize> = (0..values + body.addresses.len())
            .filter(|&name| has(&live, name) && !defined.contains(&name))
            .collect();
        kept.extend(names.iter().copied());
        let name = |name: usize| {
            if name < values {
                Name::Value(ValueId(name as u32))
            } else {
                Name::Address(AddressId((name - values) as u32))
            }
        };
        at_sites.insert(k as u32, names.into_iter().map(name).collect());
    }
    let mut frame = Frame {
        size: HOMES,
        sites: at_sites,
        ..Frame::default()
    };
    for name in kept {
        if name < values {
            frame.values.insert(ValueId(name as u32), frame.size);
            frame.size += match body.values[name] {
                Ty::Scalar(_) | Ty::Ptr(_) => 8,
                Ty::Vector(v) => v.size().next_multiple_of(8),
            };
        } else {
            let address = AddressId((name - values) as u32);
            frame.addresses.insert(address, frame.size);
            frame.size += 8;
        }
    }
    for &slot in &body.slots {
        let placed = crate::returnable::place_layout(module, recipes, slot)
            .filter(|&(_, align)| align <= 8)
            .map(|(size, align)| {
                let at = frame.size.next_multiple_of(align.max(1));
                frame.size = at + size;
                at
            });
        frame.slots.push(placed);
    }
    frame.size = frame.size.next_multiple_of(8);
    frame
}

/// The capture frame of every function of `module` that has a body, in
/// function order. A function of the module alone.
pub fn layout(module: &Module) -> Result<Vec<Option<Frame>>, String> {
    let recipes = hirsel_core_layout::compute(&module.types).map_err(|e| format!("{e:?}"))?;
    Ok(module
        .functions
        .iter()
        .map(|f| f.body.as_ref().map(|body| frame(module, &recipes, body)))
        .collect())
}

/// The link name of every function: [`Module::link_symbols`], with the two
/// declarations the rewrite adds under the names the capture runtime defines.
/// A module the rewrite did not run on has neither.
pub fn link_symbols(module: &Module) -> Vec<String> {
    let mut symbols = module.link_symbols();
    for (symbol, function) in symbols.iter_mut().zip(&module.functions) {
        if function.body.is_some() {
            continue;
        }
        let definition = &module.instances[function.instance.index()].definition;
        for (path, name) in [(ENTER_PATH, ENTER), (LEAVE_PATH, LEAVE)] {
            if *definition == DefPath::core(path) {
                *symbol = name.into();
            }
        }
    }
    symbols
}

fn sig_id(module: &mut Module, signature: Signature) -> SigId {
    let at = module
        .signatures
        .iter()
        .position(|s| *s == signature)
        .unwrap_or_else(|| {
            module.signatures.push(signature);
            module.signatures.len() - 1
        });
    SigId(at as u32)
}

fn declare(module: &mut Module, path: &str, ty: TypeId, signature: SigId) -> FuncId {
    let key = InstanceKey {
        definition: DefPath::core(path),
        arguments: vec![ty],
        dictionaries: vec![],
    };
    if let Some(f) = module
        .functions
        .iter()
        .position(|f| f.body.is_none() && module.instances[f.instance.index()] == key)
    {
        return FuncId(f as u32);
    }
    module.instances.push(key);
    module.functions.push(Function {
        instance: InstanceId(module.instances.len() as u32 - 1),
        signature,
        body: None,
        versioned: false,
        cold: false,
        pack_export: false,
    });
    FuncId(module.functions.len() as u32 - 1)
}

/// The row of a frame of `words` words: scoped storage with no cleanup.
fn frame_type(module: &mut Module, words: u64) -> TypeId {
    let name = format!("$hirsel.capture.frame.{words}");
    if let Some(row) = module.types.iter().position(|row| row.name == name) {
        return TypeId(row as u32);
    }
    module
        .types
        .push(std::sync::Arc::new(hirsel_core_layout::Shape {
            presentation: Default::default(),
            name,
            repr: hirsel_core_layout::Repr::Scoped,
            carried: hirsel_core_layout::Carried::Address,
            body: hirsel_core_layout::Body::Record(vec![hirsel_core_layout::Field {
                name: "words".into(),
                ty: hirsel_core_layout::FieldTy::Array(
                    Box::new(hirsel_core_layout::FieldTy::Scalar(Scalar::U64)),
                    words,
                ),
            }]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        }));
    TypeId(module.types.len() as u32 - 1)
}

/// Builds a body's instructions again, in block order.
struct Build<'a> {
    body: &'a mut Body,
    pointees: &'a mut Vec<crate::Pointee>,
    insts: Vec<Inst>,
    anchors: Vec<Option<crate::Anchor>>,
    signature: SigId,
}

impl Build<'_> {
    fn intern_place(&mut self, place: PlaceTy) -> Ty {
        let pt = crate::Pointee::Place(place);
        let idx = self
            .pointees
            .iter()
            .position(|p| *p == pt)
            .unwrap_or_else(|| {
                self.pointees.push(pt);
                self.pointees.len() - 1
            });
        Ty::Ptr(crate::PtRef(idx as u32))
    }
    fn emit(&mut self, inst: Inst) {
        self.insts.push(inst);
        self.anchors.push(None);
    }
    fn value(&mut self, ty: Ty) -> ValueId {
        self.body.values.push(ty);
        ValueId(self.body.values.len() as u32 - 1)
    }
    fn konst(&mut self, bits: u64) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.emit(Inst::Const { result, bits });
        result
    }
    fn address(&mut self, base: AddressBase, steps: &[Step], ty: PlaceTy) -> AddressId {
        let steps = PoolRange::push(&mut self.body.pools.steps, steps.iter().copied());
        self.body.addresses.push(AddressInfo { base, steps, ty });
        let address = AddressId(self.body.addresses.len() as u32 - 1);
        self.emit(Inst::Address {
            address,
            fail: None,
        });
        address
    }
    fn pointer(&mut self, address: AddressId) -> ValueId {
        let place = self.body.addresses[address.index()].ty;
        let ptr_ty = self.intern_place(place);
        let result = self.value(ptr_ty);
        self.emit(Inst::Pointer { result, address });
        result
    }
    /// A pointer `offset` bytes into the frame at `frame`, typed for `place`.
    fn at(&mut self, frame: ValueId, offset: u64, place: PlaceTy) -> ValueId {
        let offset = self.konst(offset);
        let address = self.address(AddressBase::Value(frame), &[Step::Byte(offset)], place);
        self.pointer(address)
    }
    /// The place of type `ty` at `offset` in the frame.
    fn home(&mut self, frame: ValueId, offset: u64, ty: Ty) -> AddressId {
        let offset = self.konst(offset);
        self.address(
            AddressBase::Value(frame),
            &[Step::Byte(offset)],
            PlaceTy::Value(ty),
        )
    }
    fn call(&mut self, callee: FuncId, frame: ValueId) {
        let args = PoolRange::push(&mut self.body.pools.args, [Arg::Value(frame)]);
        self.body.calls.push(CallSite {
            callee: Callee::Direct(callee),
            signature: self.signature,
            args,
            results: PoolRange::EMPTY,
            fail: None,
            cold: false,
        });
        let call = CallId(self.body.calls.len() as u32 - 1);
        self.emit(Inst::Call { call });
    }
}

/// Rewrite `body` to keep `frame`, a slot of row `ty`.
fn rewrite(
    body: &mut Body,
    pointees: &mut Vec<crate::Pointee>,
    frame: &Frame,
    ty: TypeId,
    [enter, leave]: [FuncId; 2],
    signature: SigId,
) -> Result<(), String> {
    // A failure a callee propagates leaves the callee's frames on the chain.
    // The block the failure continues at takes the chain back.
    let mut caught = BTreeSet::new();
    for inst in &body.insts {
        caught.extend(inst.fail(body).map(BlockId::index));
    }
    let opened: BTreeSet<usize> = (0..body.insts.len())
        .filter(|&k| opens_handler(body, k))
        .collect();
    let old = std::mem::take(&mut body.insts);
    let old_anchors = std::mem::take(&mut body.inst_anchors);
    let reentered = body.edges.iter().any(|edge| edge.target.index() == 0)
        || caught.contains(&0)
        || body.terminators.iter().any(
            |t| matches!(t, Terminator::Raise { cleanup: Some(block), .. } if block.index() == 0),
        );
    if reentered {
        return Err("capture: a body's entry block is entered again".into());
    }
    let originals = body.addresses.len();
    let slot = SlotId(body.slots.len() as u32);
    body.slots.push(PlaceTy::Declared(ty));
    let mut b = Build {
        body,
        pointees,
        insts: Vec::with_capacity(old.len()),
        anchors: Vec::with_capacity(old.len()),
        signature,
    };
    // The prologue: the frame, every home's place, and the link.
    b.emit(Inst::StorageLive { slot });
    let whole = b.address(AddressBase::Slot(slot), &[], PlaceTy::Declared(ty));
    let base = b.pointer(whole);
    let site_word = b.home(base, SITE_WORD, Ty::Scalar(Scalar::U64));
    let mut value_homes = BTreeMap::new();
    for (&value, &offset) in &frame.values {
        let ty = b.body.values[value.index()];
        value_homes.insert(value, b.home(base, offset, ty));
    }
    let mut address_homes = BTreeMap::new();
    for (&address, &offset) in &frame.addresses {
        let place = b.body.addresses[address.index()].ty;
        let ptr_ty = b.intern_place(place);
        address_homes.insert(address, b.home(base, offset, ptr_ty));
    }
    let mut placed = Vec::with_capacity(frame.slots.len());
    for (s, &offset) in frame.slots.iter().enumerate() {
        let slot_ty = b.body.slots[s];
        placed.push(offset.map(|offset| b.at(base, offset, slot_ty)));
    }
    b.call(enter, base);
    for info in &mut b.body.addresses[..originals] {
        if let AddressBase::Slot(s) = info.base
            && let Some(pointer) = placed[s.index()]
        {
            info.base = AddressBase::Value(pointer);
        }
    }
    let prologue = (std::mem::take(&mut b.insts), std::mem::take(&mut b.anchors));
    let mut prologue = Some(prologue);
    for block in 0..b.body.blocks.len() {
        let start = b.insts.len() as u32;
        if let Some((insts, anchors)) = prologue.take() {
            b.insts.extend(insts);
            b.anchors.extend(anchors);
        }
        let range = b.body.blocks[block].insts;
        let first = range.start as usize;
        let mut relink = caught.contains(&block);
        for k in first..first + range.len as usize {
            if relink && !opened.contains(&k) {
                b.call(leave, base);
                b.call(enter, base);
                relink = false;
            }
            match old[k] {
                Inst::StorageLive { slot } | Inst::StorageDead { slot }
                    if placed[slot.index()].is_some() =>
                {
                    continue;
                }
                _ => {}
            }
            if let Some(names) = frame.sites.get(&(k as u32)) {
                let site = b.konst(k as u64);
                b.emit(Inst::Store {
                    address: site_word,
                    value: site,
                });
                for name in names {
                    match *name {
                        Name::Value(value) => b.emit(Inst::Store {
                            address: value_homes[&value],
                            value,
                        }),
                        Name::Address(address) => {
                            let value = b.pointer(address);
                            b.emit(Inst::Store {
                                address: address_homes[&address],
                                value,
                            });
                        }
                    }
                }
            }
            b.insts.push(old[k].clone());
            b.anchors.push(old_anchors.get(k).copied().flatten());
        }
        if relink {
            b.call(leave, base);
            b.call(enter, base);
        }
        if matches!(
            b.body.terminators[block],
            Terminator::Return(_) | Terminator::Propagate | Terminator::Raise { cleanup: None, .. }
        ) {
            b.call(leave, base);
            b.emit(Inst::StorageDead { slot });
        }
        b.body.blocks[block].insts = PoolRange::new(start, b.insts.len() as u32 - start);
    }
    let Build { insts, anchors, .. } = b;
    body.insts = insts;
    body.inst_anchors = anchors;
    Ok(())
}

/// Run the capture rewrite on every body of `module`.
pub fn apply(module: &mut Module) -> Result<(), String> {
    let frames = layout(module)?;
    for (f, frame) in frames.iter().enumerate() {
        // A body with no site is never suspended and calls nothing: no
        // frame of it is ever read.
        let Some(frame) = frame.as_ref().filter(|frame| !frame.sites.is_empty()) else {
            continue;
        };
        let ty = frame_type(module, frame.size / 8);
        let frame_ptr =
            Ty::Ptr(module.intern_pointee(crate::Pointee::Place(PlaceTy::Declared(ty))));
        let signature = sig_id(
            module,
            Signature::new(vec![Param::Value(frame_ptr)], vec![], None),
        );
        let entries = [
            declare(module, ENTER_PATH, ty, signature),
            declare(module, LEAVE_PATH, ty, signature),
        ];
        let mut body = module.functions[f].body.take().expect("a laid out body");
        let res = rewrite(
            &mut body,
            &mut module.pointees,
            frame,
            ty,
            entries,
            signature,
        );
        module.functions[f].body = Some(body);
        res?;
    }
    Ok(())
}
