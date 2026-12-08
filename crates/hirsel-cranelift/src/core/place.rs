//! Place lowering reads the producer's layout recipe. It never derives a second
//! layout, infers ownership, or checks its producer's field/type decisions.
use super::function::{Address, Function};
use super::*;
use cranelift_codegen::ir::{MemFlagsData, Value};
use hirsel_core_layout::{FieldTy, Fixed, Layout, Recipe, RecipeRow, Repr};

pub(super) enum SlotHome {
    Stack(ir::StackSlot),
    Result(Value),
}

#[derive(Clone, Copy)]
enum At<'a> {
    Other,
    Declared(TypeId),
    Box(TypeId),
    Pointer(TypeId),
    Counted(TypeId),
    Node(TypeId),
    Env(TypeId),
    PtrVal(c::PtId),
    Array(&'a FieldTy, u64),
}

fn fixed(layouts: &[RecipeRow], id: TypeId) -> Result<&Fixed> {
    match &layouts[id.index()].layout {
        Layout::Fixed(f) => Ok(f),
        Layout::Compact(_) => Err(unsupported(
            "compact value projection requires its extent recipe",
        )),
    }
}
/// A resource or region value is held as a pointer to its block (MEM-5, MEM-24).
fn by_block(input: &c::Module, id: TypeId) -> bool {
    matches!(input.types[id.index()].repr, Repr::Resource | Repr::Region)
}
fn held<'a>(input: &c::Module, id: TypeId) -> At<'a> {
    if by_block(input, id) {
        At::Pointer(id)
    } else {
        At::Declared(id)
    }
}
fn field_at<'a>(input: &c::Module, t: &'a FieldTy) -> At<'a> {
    match t.projection_type(&input.types) {
        FieldTy::Inline(t) => held(input, TypeId(t.0)),
        FieldTy::Box(t) => At::Box(TypeId(t.0)),
        FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => At::Counted(TypeId(t.0)),
        FieldTy::Ptr(pt) => At::PtrVal(*pt),
        FieldTy::Array(e, n) => At::Array(e, *n),
        _ => At::Other,
    }
}
fn place_at<'a>(input: &c::Module, p: PlaceTy) -> At<'a> {
    match p {
        PlaceTy::Declared(t) => held(input, t),
        PlaceTy::Value(Ty::Ptr(pt)) => At::PtrVal(pt),
        PlaceTy::Value(_) => At::Other,
    }
}
fn pointee_at<'a>(input: &c::Module, pt: c::PtId) -> At<'a> {
    match &input.pointees[pt.index()] {
        c::Pointee::Place(p) => place_at(input, *p),
        c::Pointee::Node(FieldTy::Inline(t)) => At::Declared(TypeId(t.0)),
        c::Pointee::Node(FieldTy::Box(t)) => held(input, TypeId(t.0)),
        c::Pointee::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
            At::Node(TypeId(t.0))
        }
        c::Pointee::Env(t) => At::Env(*t),
        c::Pointee::Static(d) => match &input.statics[d.index()] {
            c::Static::Aggregate { ty, .. } => held(input, *ty),
            c::Static::Computed {
                ty: FieldTy::Inline(t),
                ..
            } => held(input, TypeId(t.0)),
            _ => At::Other,
        },
        _ => At::Other,
    }
}
pub(super) fn storage(input: &c::Module, layouts: &[RecipeRow], p: PlaceTy) -> Result<(u64, u64)> {
    Ok(match p {
        PlaceTy::Value(Ty::Vector(v)) => (v.size(), 16),
        PlaceTy::Value(t) => {
            let n = u64::from(ty(t).bytes());
            (n, n)
        }
        PlaceTy::Declared(t) if by_block(input, t) => (8, 8),
        PlaceTy::Declared(t) => {
            let f = fixed(layouts, t)?;
            (f.size, f.align)
        }
    })
}
impl<'c> Function<'_, '_, 'c> {
    fn base_at(&self, a: &AddressInfo) -> Result<At<'c>> {
        Ok(match a.base {
            AddressBase::Slot(s) => place_at(self.input, self.body.slots[s.index()]),
            AddressBase::Address(a) => self.address_at(a)?,
            AddressBase::Value(v) => match self.body.values[v.index()] {
                Ty::Ptr(pt) => match self.input.pointees[pt.index()] {
                    c::Pointee::Storage(_) => match a.ty {
                        PlaceTy::Declared(t) if a.steps.len == 0 => held(self.input, t),
                        _ => At::Other,
                    },
                    _ => pointee_at(self.input, pt),
                },
                _ => At::Other,
            },
        })
    }
    fn next_at(&self, at: At<'c>, step: Step, ty: PlaceTy) -> Result<At<'c>> {
        Ok(match step {
            Step::Byte(_) | Step::Index(_) => place_at(self.input, ty),
            Step::Seq(_) => At::Other,
            Step::Deref => match at {
                At::Pointer(t) => At::Declared(t),
                At::Box(t) => held(self.input, t),
                At::Counted(t) => held(self.input, t),
                At::PtrVal(pt) => pointee_at(self.input, pt),
                _ => At::Other,
            },
            Step::Element(_) => {
                let At::Array(e, _) = at else {
                    unreachable!("array place")
                };
                field_at(self.input, e)
            }
            Step::Field(f) => match at {
                At::Node(t) => match f {
                    0 => At::Other,
                    1 => held(self.input, t),
                    _ => unreachable!("counted node field"),
                },
                At::Env(t) => match f {
                    1 => At::Declared(t),
                    _ => unreachable!("env payload field"),
                },
                At::Declared(t) => field_at(
                    self.input,
                    &self.input.types[t.index()].fields(None).unwrap()[f as usize].ty,
                ),
                _ => unreachable!("declared field place"),
            },
            Step::CaseField { case, field: f } => {
                let At::Declared(t) = at else {
                    unreachable!("declared field place")
                };
                field_at(
                    self.input,
                    &self.input.types[t.index()].fields(Some(case)).unwrap()[f as usize].ty,
                )
            }
        })
    }
    fn address_at(&self, id: AddressId) -> Result<At<'c>> {
        let a = &self.body.addresses[id.index()];
        let mut at = self.base_at(a)?;
        for &step in a.steps.get(&self.body.pools.steps).unwrap() {
            at = self.next_at(at, step, a.ty)?;
        }
        Ok(at)
    }
    pub fn address(&mut self, id: AddressId, fail: Option<BlockId>) -> Result<Address> {
        let a = &self.body.addresses[id.index()];
        let mut at = self.base_at(a)?;
        let mut ptr = match a.base {
            AddressBase::Slot(s) => match self.slots[s.index()] {
                SlotHome::Stack(slot) => self.b.ins().stack_addr(types::I64, slot, 0).into(),
                SlotHome::Result(value) => value.into(),
            },
            AddressBase::Value(v) => {
                let p = self.get(v);
                if self.null_guard.base(id) {
                    self.null_check(p);
                }
                p.into()
            }
            AddressBase::Address(a) => self.addr_parts(a),
        };
        for &step in a.steps.get(&self.body.pools.steps).unwrap() {
            ptr = match step {
                Step::Byte(v) => {
                    let offset = self.get(v);
                    let offset = self.resize(offset, types::I64, false);
                    Address {
                        base: self.b.ins().iadd(ptr.base, offset),
                        offset: ptr.offset,
                    }
                }
                Step::Seq(w) => self.offset_address(ptr, w.offset()),
                Step::Deref => {
                    let p =
                        self.b
                            .ins()
                            .load(types::I64, MemFlagsData::new(), ptr.base, ptr.offset);
                    self.null_check(p);
                    if matches!(at, At::Counted(_)) {
                        Address { base: p, offset: 8 }
                    } else {
                        p.into()
                    }
                }
                Step::Field(f) => match at {
                    At::Node(_) => match f {
                        0 => ptr,
                        1 => self.offset_address(ptr, 8),
                        _ => unreachable!("counted node field"),
                    },
                    At::Env(_) => match f {
                        1 => self.offset_address(ptr, 8),
                        _ => unreachable!("env payload field"),
                    },
                    At::Declared(t) => {
                        let offset = fixed(self.layouts, t)?.offsets[0][f as usize];
                        self.offset_address(ptr, offset)
                    }
                    _ => unreachable!("declared field place"),
                },
                Step::CaseField { case, field: f } => {
                    let At::Declared(t) = at else {
                        unreachable!("declared field place")
                    };
                    let offset = fixed(self.layouts, t)?.offsets[case as usize][f as usize];
                    self.offset_address(ptr, offset)
                }
                Step::Index(v) => {
                    let stride = storage(self.input, self.layouts, a.ty)?.0;
                    let index = self.get(v);
                    let index = self.resize(index, types::I64, false);
                    let offset = self.b.ins().imul_imm_s(index, stride as i64);
                    Address {
                        base: self.b.ins().iadd(ptr.base, offset),
                        offset: ptr.offset,
                    }
                }
                Step::Element(v) => {
                    let At::Array(e, n) = at else {
                        unreachable!("inline array")
                    };
                    let stride =
                        hirsel_core_layout::field_size(&self.input.types, self.layouts, e).0;
                    let i = self.get(v);
                    let i = self.resize(i, types::I64, false);
                    let outside = self.b.ins().icmp_imm_s(
                        ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
                        i,
                        n as i64,
                    );
                    self.guard(outside, 1, fail)?;
                    let off = self.b.ins().imul_imm_s(i, stride as i64);
                    Address {
                        base: self.b.ins().iadd(ptr.base, off),
                        offset: ptr.offset,
                    }
                }
            };
            at = self.next_at(at, step, a.ty)?;
        }
        Ok(ptr)
    }
    pub fn case(&mut self, address: AddressId, value: Option<u32>) -> Result<Option<Value>> {
        let At::Declared(t) = self.address_at(address)? else {
            unreachable!("variant place")
        };
        let tag = fixed(self.layouts, t)?.tag.unwrap();
        let address = self.addr(address);
        if let Some(value) = value {
            super::case::set_case(&mut self.b, &tag, value, address, MemFlagsData::new());
            Ok(None)
        } else {
            Ok(Some(super::case::case_value(
                &mut self.b,
                &tag,
                address,
                MemFlagsData::new(),
            )))
        }
    }
}
