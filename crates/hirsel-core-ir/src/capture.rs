use crate::extent::operands;
use crate::liveness::{has, live_after};
use crate::{
    AddressBase, AddressId, AddressInfo, Arg, BlockId, Body, CallId, CallSite, Callee, FuncId,
    Function, Inst, InstanceId, InstanceKey, Loan, Module, Param, PlaceTy, PoolRange, RtOp, Scalar,
    SigId, Signature, SlotId, Step, Terminator, Ty, TypeId, ValueId,
};
use hirsel_core_ids::DefPath;
use std::collections::{BTreeMap, BTreeSet};

pub const KEY_TAG: &str = "hirsel.capture.v1";
pub const ENTER: &str = "hirsel_capture_enter";
pub const LEAVE: &str = "hirsel_capture_leave";
pub const ANCHORS: &str = "hirsel_capture_anchors";

pub const SITE_WORD: u64 = 0;
const HOMES: u64 = 16;

const ENTER_PATH: &str = "capture.enter";
const LEAVE_PATH: &str = "capture.leave";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Name {
    Value(ValueId),
    Address(AddressId),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Frame {
    pub size: u64,
    pub values: BTreeMap<ValueId, u64>,
    pub addresses: BTreeMap<AddressId, u64>,
    pub slots: Vec<Option<u64>>,
    pub sites: BTreeMap<u32, Vec<Name>>,
}

/// Whether instruction `k` opens a handler block: `rt.isolate_catch` must
/// stay first in its block, and no task is suspended at it.
fn opens_handler(body: &Body, k: usize) -> bool {
    matches!(body.insts[k], Inst::Call { call }
        if body.calls[call.index()].callee == Callee::Runtime(RtOp::IsolateCatch))
}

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

pub fn layout(module: &Module) -> Result<Vec<Option<Frame>>, String> {
    let recipes = hirsel_core_layout::compute(&module.types).map_err(|e| format!("{e:?}"))?;
    Ok(module
        .functions
        .iter()
        .map(|f| f.body.as_ref().map(|body| frame(module, &recipes, body)))
        .collect())
}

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

struct FrameFields {
    ty: TypeId,
    site: u32,
    values: BTreeMap<ValueId, (u32, bool)>,
    addresses: BTreeMap<AddressId, u32>,
    slots: Vec<Option<u32>>,
}

fn frame_type(
    module: &mut Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    body: &Body,
    func_index: usize,
    frame: &Frame,
) -> FrameFields {
    use hirsel_core_layout::{Body as RowBody, Carried, Field, FieldTy, Repr, Shape, TypeRef};

    #[derive(Clone)]
    enum Entry {
        Value(ValueId, Ty, bool),
        Address(AddressId, crate::PtRef),
        Slot(usize, PlaceTy),
    }

    let mut items: Vec<(u64, u64, Entry)> = Vec::new();
    for (&v, &off) in &frame.values {
        let ty = body.values[v.index()];
        let (sz, raw_vec) = match ty {
            Ty::Scalar(s) => (s.size(), false),
            Ty::Ptr(_) => (8, false),
            Ty::Vector(vec_ty) => (vec_ty.size(), off % vec_ty.size() != 0),
        };
        items.push((off, sz, Entry::Value(v, ty, raw_vec)));
    }
    for (&a, &off) in &frame.addresses {
        let place = body.addresses[a.index()].ty;
        let pt = module.intern_pointee(crate::Pointee::Place(place));
        items.push((off, 8, Entry::Address(a, pt)));
    }
    for (s, &off) in frame.slots.iter().enumerate() {
        if let Some(off) = off {
            let slot_ty = body.slots[s];
            let (sz, _) = crate::returnable::place_layout(module, recipes, slot_ty)
                .expect("placed capture slot has fixed layout");
            items.push((off, sz, Entry::Slot(s, slot_ty)));
        }
    }
    items.sort_by_key(|(off, _, _)| *off);

    let mut fields = vec![
        Field {
            name: "site".into(),
            ty: FieldTy::Scalar(Scalar::U64),
        },
        Field {
            name: "parent".into(),
            ty: FieldTy::Scalar(Scalar::U64),
        },
    ];
    let mut cursor = HOMES;
    let mut pad_n = 0u32;
    let mut values = BTreeMap::new();
    let mut addresses = BTreeMap::new();
    let mut slots = vec![None; frame.slots.len()];

    for (off, sz, entry) in items {
        if cursor < off {
            fields.push(Field {
                name: format!("pad_{pad_n}"),
                ty: FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U8)), off - cursor),
            });
            pad_n += 1;
        }
        let idx = fields.len() as u32;
        match entry {
            Entry::Value(v, ty, raw_vec) => {
                let fty = match ty {
                    Ty::Scalar(s) => FieldTy::Scalar(s),
                    Ty::Ptr(pt) => FieldTy::Ptr(pt),
                    Ty::Vector(vec_ty) if !raw_vec => FieldTy::Vector(vec_ty),
                    Ty::Vector(vec_ty) => {
                        FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U8)), vec_ty.size())
                    }
                };
                fields.push(Field {
                    name: format!("v{}", v.0),
                    ty: fty,
                });
                values.insert(v, (idx, raw_vec));
            }
            Entry::Address(a, pt) => {
                fields.push(Field {
                    name: format!("a{}", a.0),
                    ty: FieldTy::Ptr(pt),
                });
                addresses.insert(a, idx);
            }
            Entry::Slot(s, place) => {
                let fty = match place {
                    PlaceTy::Value(Ty::Scalar(sc)) => FieldTy::Scalar(sc),
                    PlaceTy::Value(Ty::Vector(v)) => FieldTy::Vector(v),
                    PlaceTy::Value(Ty::Ptr(pt)) => FieldTy::Ptr(pt),
                    PlaceTy::Declared(t) => FieldTy::Inline(TypeRef(t.0)),
                };
                fields.push(Field {
                    name: format!("s{s}"),
                    ty: fty,
                });
                slots[s] = Some(idx);
            }
        }
        cursor = off + sz;
    }
    if cursor < frame.size {
        fields.push(Field {
            name: format!("pad_{pad_n}"),
            ty: FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U8)), frame.size - cursor),
        });
    }

    let name = format!("$hirsel.capture.frame.f{func_index}");
    module.types.push(std::sync::Arc::new(Shape {
        presentation: Default::default(),
        name,
        repr: Repr::Scoped,
        carried: Carried::Address,
        body: RowBody::Record(fields),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    }));
    FrameFields {
        ty: TypeId(module.types.len() as u32 - 1),
        site: 0,
        values,
        addresses,
        slots,
    }
}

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
    fn at_field(&mut self, frame: ValueId, field: u32, place: PlaceTy) -> ValueId {
        let address = self.address(AddressBase::Value(frame), &[Step::Field(field)], place);
        self.pointer(address)
    }
    fn home_field(&mut self, frame: ValueId, field: u32, ty: Ty, raw_vec: bool) -> AddressId {
        if raw_vec {
            let zero = self.konst(0);
            self.address(
                AddressBase::Value(frame),
                &[Step::Field(field), Step::Byte(zero)],
                PlaceTy::Value(ty),
            )
        } else {
            self.address(
                AddressBase::Value(frame),
                &[Step::Field(field)],
                PlaceTy::Value(ty),
            )
        }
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

fn rewrite(
    body: &mut Body,
    pointees: &mut Vec<crate::Pointee>,
    frame: &Frame,
    fields: &FrameFields,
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
    body.slots.push(PlaceTy::Declared(fields.ty));
    let mut b = Build {
        body,
        pointees,
        insts: Vec::with_capacity(old.len()),
        anchors: Vec::with_capacity(old.len()),
        signature,
    };
    b.emit(Inst::StorageLive { slot });
    let whole = b.address(AddressBase::Slot(slot), &[], PlaceTy::Declared(fields.ty));
    let base = b.pointer(whole);
    let site_word = b.home_field(base, fields.site, Ty::Scalar(Scalar::U64), false);
    let mut value_homes = BTreeMap::new();
    for (&value, &(field, raw_vec)) in &fields.values {
        let ty = b.body.values[value.index()];
        value_homes.insert(value, b.home_field(base, field, ty, raw_vec));
    }
    let mut address_homes = BTreeMap::new();
    for (&address, &field) in &fields.addresses {
        let place = b.body.addresses[address.index()].ty;
        let ptr_ty = b.intern_place(place);
        address_homes.insert(address, b.home_field(base, field, ptr_ty, false));
    }
    let mut placed = Vec::with_capacity(fields.slots.len());
    for (s, &field) in fields.slots.iter().enumerate() {
        let slot_ty = b.body.slots[s];
        placed.push(field.map(|field| b.at_field(base, field, slot_ty)));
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

pub fn apply(module: &mut Module) -> Result<(), String> {
    let recipes = hirsel_core_layout::compute(&module.types).map_err(|e| format!("{e:?}"))?;
    let frames = layout(module)?;
    for (f, frame) in frames.iter().enumerate() {
        let Some(frame) = frame.as_ref().filter(|frame| !frame.sites.is_empty()) else {
            continue;
        };
        let body_ref = module.functions[f].body.take().expect("a laid out body");
        let fields = frame_type(module, &recipes, &body_ref, f, frame);
        let ty = fields.ty;
        let frame_pt = module.intern_pointee(crate::Pointee::Place(PlaceTy::Declared(ty)));
        let signature = sig_id(
            module,
            Signature::new(
                vec![Param::Borrow {
                    pt: frame_pt,
                    loan: Loan::Mut,
                }],
                vec![],
                None,
            ),
        );
        let entries = [
            declare(module, ENTER_PATH, ty, signature),
            declare(module, LEAVE_PATH, ty, signature),
        ];
        let mut body = body_ref;
        let res = rewrite(
            &mut body,
            &mut module.pointees,
            frame,
            &fields,
            entries,
            signature,
        );
        module.functions[f].body = Some(body);
        res?;
    }
    Ok(())
}
