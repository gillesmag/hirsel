//! Specialization can drop bodies whose orphaned `rt.static_string` signatures
//! still reference static pointees that `wf` refuses when unused.
use hirsel_core_ir::renumber::{self, Renumber};
use hirsel_core_ir::*;
use hirsel_core_layout::Shape;

#[derive(Clone, Copy)]
enum Ref {
    Signature(SigId),
    Pointee(PtId),
    Static(StaticId),
}

#[derive(Default)]
pub(super) struct Named {
    signatures: Vec<bool>,
    pointees: Vec<bool>,
    statics: Vec<bool>,
    unread: Vec<Ref>,
}

impl Named {
    pub(super) fn grow(&mut self, m: &Module) {
        self.signatures.resize(m.signatures.len(), false);
        self.pointees.resize(m.pointees.len(), false);
        self.statics.resize(m.statics.len(), false);
    }

    fn name(&mut self, row: Ref) {
        let seen = match row {
            Ref::Signature(g) => &mut self.signatures[g.index()],
            Ref::Pointee(p) => &mut self.pointees[p.index()],
            Ref::Static(d) => &mut self.statics[d.index()],
        };
        if !std::mem::replace(seen, true) {
            self.unread.push(row);
        }
    }
}

impl Renumber for Named {
    fn ty(&mut self, ty: TypeId) -> TypeId {
        ty
    }
    fn signature(&mut self, signature: SigId) -> SigId {
        self.name(Ref::Signature(signature));
        signature
    }
    fn pointee(&mut self, pointee: PtId) -> PtId {
        self.name(Ref::Pointee(pointee));
        pointee
    }
    fn function(&mut self, function: FuncId) -> FuncId {
        function
    }
    fn data(&mut self, data: StaticId) -> StaticId {
        self.name(Ref::Static(data));
        data
    }
    fn item(&mut self, item: ItemId) -> ItemId {
        item
    }
}

struct Kept {
    signatures: Vec<Option<u32>>,
    pointees: Vec<Option<u32>>,
    statics: Vec<Option<u32>>,
}

fn kept(named: &[bool]) -> Vec<Option<u32>> {
    let mut next = 0;
    named
        .iter()
        .map(|&named| {
            named.then(|| {
                next += 1;
                next - 1
            })
        })
        .collect()
}

fn new(kept: &[Option<u32>], old: u32) -> u32 {
    kept[old as usize].expect("the join keeps every row something it keeps names")
}

impl Renumber for Kept {
    fn ty(&mut self, ty: TypeId) -> TypeId {
        ty
    }
    fn signature(&mut self, signature: SigId) -> SigId {
        SigId(new(&self.signatures, signature.0))
    }
    fn pointee(&mut self, pointee: PtId) -> PtId {
        hirsel_core_layout::PtRef(new(&self.pointees, pointee.0))
    }
    fn function(&mut self, function: FuncId) -> FuncId {
        function
    }
    fn data(&mut self, data: StaticId) -> StaticId {
        StaticId(new(&self.statics, data.0))
    }
    fn item(&mut self, item: ItemId) -> ItemId {
        item
    }
}

fn retain<T>(rows: &mut Vec<T>, named: &[bool]) {
    let mut named = named.iter();
    rows.retain(|_| *named.next().expect("a mark for each row"));
}

pub(super) fn keep_named(m: &mut Module, mut named: Named) {
    named.grow(m);
    for f in &m.functions {
        named.signature(f.signature);
    }
    for row in &m.types {
        if row.numbered() {
            renumber::shape(&mut named, &mut Shape::clone(row));
        }
    }
    while let Some(row) = named.unread.pop() {
        match row {
            Ref::Signature(g) => {
                renumber::signature(&mut named, &mut m.signatures[g.index()].clone());
            }
            Ref::Pointee(p) => renumber::pointee(&mut named, &mut m.pointees[p.index()].clone()),
            Ref::Static(d) => {
                if let Static::Computed { .. } = m.statics[d.index()] {
                    renumber::data(&mut named, &mut m.statics[d.index()].clone());
                }
            }
        }
    }
    if [&named.signatures, &named.pointees, &named.statics]
        .iter()
        .all(|named| named.iter().all(|&n| n))
    {
        return;
    }
    let mut map = Kept {
        signatures: kept(&named.signatures),
        pointees: kept(&named.pointees),
        statics: kept(&named.statics),
    };
    retain(&mut m.signatures, &named.signatures);
    retain(&mut m.pointees, &named.pointees);
    retain(&mut m.statics, &named.statics);
    for f in &mut m.functions {
        f.signature = map.signature(f.signature);
        if let Some(body) = &mut f.body {
            renumber::body(&mut map, body);
        }
    }
    for row in &mut m.types {
        if row.numbered() {
            let mut shape = Shape::clone(row);
            renumber::shape(&mut map, &mut shape);
            if shape != **row {
                *row = Row::new(shape);
            }
        }
    }
    for signature in &mut m.signatures {
        renumber::signature(&mut map, signature);
    }
    for pointee in &mut m.pointees {
        renumber::pointee(&mut map, pointee);
    }
    for data in &mut m.statics {
        renumber::data(&mut map, data);
    }
}
