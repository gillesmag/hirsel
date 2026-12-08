//! Direct compact tagged-varint encoder for [`Module`] and [`DebugRows`].
//!
//! Emits the exact wire format produced by `hirsel_core_ids::encoding::write_compact_vec`
//! without serde per-field dispatch or per-byte capacity checks. When row relocation is
//! active, falls back to `write_compact_vec`.

use super::*;
use crate::debug_bundle::{DebugBinding, DebugLocation, DebugRows};
use hirsel_core_ids::{DefPath, encoding};
use hirsel_core_layout::show::{Hint, Presentation};
use hirsel_core_layout::{
    Body as ShapeBody, Carried, Field, FieldTy, Repr, Scalar, Shape, Ty, Vector, Width,
};
use serde::Serialize;
use std::io;
use std::ptr;

/// Encode `module` into `out` in the exact compact tagged-varint format of
/// `hirsel_core_ids::encoding::write_compact_vec`.
pub fn write_compact_module(out: &mut Vec<u8>, module: &Module) -> io::Result<()> {
    if hirsel_core_ids::relocate::is_active() {
        return encoding::write_compact_vec(out, module);
    }
    let mut w = FastVec::new(out);
    w.module(module);
    w.finish()
}

/// Encode `rows` (`&[&DebugRows]`) into `out` in the exact compact tagged-varint format
/// of `hirsel_core_ids::encoding::write_compact_vec`.
pub fn write_compact_debug_rows(out: &mut Vec<u8>, rows: &[&DebugRows]) -> io::Result<()> {
    if hirsel_core_ids::relocate::is_active() {
        return encoding::write_compact_vec(out, rows);
    }
    let mut w = FastVec::new(out);
    w.debug_rows_slice(rows);
    w.finish()
}

struct FastVec<'a> {
    out: &'a mut Vec<u8>,
    ptr: *mut u8,
    end: *mut u8,
    err: Option<io::Error>,
}

impl<'a> FastVec<'a> {
    #[inline(always)]
    fn new(out: &'a mut Vec<u8>) -> Self {
        let len = out.len();
        let cap = out.capacity();
        let base = out.as_mut_ptr();
        // SAFETY: `len <= cap`, so both pointers are within or one past the allocation.
        let (ptr, end) = unsafe { (base.add(len), base.add(cap)) };
        Self {
            out,
            ptr,
            end,
            err: None,
        }
    }

    #[inline(always)]
    fn flush(&mut self) {
        // SAFETY: `ptr` is within `out`'s allocation and every byte in `0..len` is initialized.
        unsafe {
            let len = self.ptr.offset_from(self.out.as_ptr()) as usize;
            self.out.set_len(len);
        }
    }

    #[inline(always)]
    fn reload(&mut self) {
        let len = self.out.len();
        let cap = self.out.capacity();
        let base = self.out.as_mut_ptr();
        // SAFETY: `len <= cap`.
        unsafe {
            self.ptr = base.add(len);
            self.end = base.add(cap);
        }
    }

    #[inline(always)]
    fn finish(mut self) -> io::Result<()> {
        self.flush();
        let err = self.err.take();
        std::mem::forget(self);
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    #[inline(always)]
    fn ensure(&mut self, n: usize) {
        if (self.end as usize).wrapping_sub(self.ptr as usize) < n {
            self.grow(n);
        }
    }

    #[cold]
    #[inline(never)]
    fn grow(&mut self, n: usize) {
        self.flush();
        self.out.reserve(n);
        self.reload();
    }

    #[inline(always)]
    fn u8_u(&mut self, v: u8) {
        // SAFETY: caller ensured >= 1 byte of spare capacity.
        unsafe {
            *self.ptr = v;
            self.ptr = self.ptr.add(1);
        }
    }

    #[inline(always)]
    fn bool_u(&mut self, v: bool) {
        self.u8_u(u8::from(v));
    }

    #[cold]
    #[inline(never)]
    fn var_u32_slow(&mut self, v: u32) {
        // SAFETY: caller ensured >= 5 bytes of spare capacity.
        unsafe {
            if v <= u16::MAX as u32 {
                *self.ptr = 251;
                (self.ptr.add(1) as *mut u16).write_unaligned((v as u16).to_le());
                self.ptr = self.ptr.add(3);
            } else {
                *self.ptr = 252;
                (self.ptr.add(1) as *mut u32).write_unaligned(v.to_le());
                self.ptr = self.ptr.add(5);
            }
        }
    }

    #[inline(always)]
    fn var_u32_u(&mut self, v: u32) {
        if v <= 250 {
            self.u8_u(v as u8);
        } else {
            self.var_u32_slow(v);
        }
    }

    #[inline(always)]
    fn var_u32_anchor_u(&mut self, v: u32) {
        // SAFETY: caller ensured >= 5 bytes of spare capacity.
        unsafe {
            if v <= 250 {
                *self.ptr = v as u8;
                self.ptr = self.ptr.add(1);
            } else if v <= u16::MAX as u32 {
                *self.ptr = 251;
                (self.ptr.add(1) as *mut u16).write_unaligned((v as u16).to_le());
                self.ptr = self.ptr.add(3);
            } else {
                *self.ptr = 252;
                (self.ptr.add(1) as *mut u32).write_unaligned(v.to_le());
                self.ptr = self.ptr.add(5);
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn var_u64_slow(&mut self, v: u64) {
        // SAFETY: caller ensured >= 9 bytes of spare capacity.
        unsafe {
            if v <= u16::MAX as u64 {
                *self.ptr = 251;
                (self.ptr.add(1) as *mut u16).write_unaligned((v as u16).to_le());
                self.ptr = self.ptr.add(3);
            } else if v <= u32::MAX as u64 {
                *self.ptr = 252;
                (self.ptr.add(1) as *mut u32).write_unaligned((v as u32).to_le());
                self.ptr = self.ptr.add(5);
            } else {
                *self.ptr = 253;
                (self.ptr.add(1) as *mut u64).write_unaligned(v.to_le());
                self.ptr = self.ptr.add(9);
            }
        }
    }

    #[inline(always)]
    fn var_u64_u(&mut self, v: u64) {
        if v <= 250 {
            self.u8_u(v as u8);
        } else {
            self.var_u64_slow(v);
        }
    }

    #[inline(always)]
    fn len(&mut self, n: usize) {
        self.ensure(9);
        self.var_u64_u(n as u64);
    }

    #[inline(always)]
    fn bytes(&mut self, b: &[u8]) {
        self.ensure(9 + b.len());
        self.var_u64_u(b.len() as u64);
        // SAFETY: ensured `b.len()` bytes after varint.
        unsafe {
            ptr::copy_nonoverlapping(b.as_ptr(), self.ptr, b.len());
            self.ptr = self.ptr.add(b.len());
        }
    }

    #[inline(always)]
    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    #[inline(always)]
    fn opt_u32_u(&mut self, v: Option<u32>) {
        match v {
            None => self.u8_u(0),
            Some(x) => {
                self.u8_u(1);
                self.var_u32_u(x);
            }
        }
    }

    #[inline(always)]
    fn pool_range_u<T>(&mut self, r: PoolRange<T>) {
        self.var_u32_u(r.start);
        self.var_u32_u(r.len);
    }

    #[inline(always)]
    fn anchor_u(&mut self, a: Anchor) {
        self.var_u32_u(a.item.0);
        self.var_u32_anchor_u(a.start);
        self.var_u32_anchor_u(a.end);
    }

    #[inline(always)]
    fn opt_anchor_u(&mut self, a: Option<Anchor>) {
        match a {
            None => self.u8_u(0),
            Some(a) => {
                self.u8_u(1);
                self.anchor_u(a);
            }
        }
    }

    #[inline(always)]
    fn scalar_u(&mut self, s: Scalar) {
        self.u8_u(s as u8);
    }

    #[inline(always)]
    fn vector_u(&mut self, v: Vector) {
        self.u8_u(v as u8);
    }

    #[inline(always)]
    fn ty_u(&mut self, t: Ty) {
        match t {
            Ty::Scalar(s) => {
                self.u8_u(0);
                self.scalar_u(s);
            }
            Ty::Ptr(pt) => {
                self.u8_u(1);
                self.var_u32_u(pt.0);
            }
            Ty::Vector(v) => {
                self.u8_u(2);
                self.vector_u(v);
            }
        }
    }

    #[inline(always)]
    fn place_ty_u(&mut self, t: PlaceTy) {
        match t {
            PlaceTy::Value(v) => {
                self.u8_u(0);
                self.ty_u(v);
            }
            PlaceTy::Declared(id) => {
                self.u8_u(1);
                self.var_u32_u(id.0);
            }
        }
    }

    #[inline(always)]
    fn step_u(&mut self, s: Step) {
        match s {
            Step::Deref => self.u8_u(0),
            Step::Field(f) => {
                self.u8_u(1);
                self.var_u32_u(f);
            }
            Step::CaseField { case, field } => {
                self.u8_u(2);
                self.var_u32_u(case);
                self.var_u32_u(field);
            }
            Step::Index(v) => {
                self.u8_u(3);
                self.var_u32_u(v.0);
            }
            Step::Element(v) => {
                self.u8_u(4);
                self.var_u32_u(v.0);
            }
            Step::Byte(v) => {
                self.u8_u(5);
                self.var_u32_u(v.0);
            }
            Step::Seq(w) => {
                self.u8_u(6);
                self.u8_u(w as u8);
            }
        }
    }

    #[inline(always)]
    fn arg_u(&mut self, a: Arg) {
        match a {
            Arg::Value(v) => {
                self.u8_u(0);
                self.var_u32_u(v.0);
            }
            Arg::Address(a) => {
                self.u8_u(1);
                self.var_u32_u(a.0);
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn serde_fallback<T: Serialize + ?Sized>(&mut self, value: &T) {
        if self.err.is_some() {
            return;
        }
        self.flush();
        if let Err(e) = encoding::write_compact_vec(self.out, value) {
            self.err = Some(e);
        }
        self.reload();
    }

    fn def_path(&mut self, p: &DefPath) {
        self.str(&p.0.package.name);
        self.str(&p.0.package.version);
        self.len(p.0.modules.len());
        for m in &p.0.modules {
            self.str(m);
        }
        self.str(&p.0.name);
    }

    fn hint(&mut self, h: &Hint) {
        self.ensure(1);
        match h {
            Hint::Layout => self.u8_u(0),
            Hint::String => self.u8_u(1),
            Hint::Fixed(s) => {
                self.u8_u(2);
                self.str(s);
            }
            Hint::Element(inner) => {
                self.u8_u(3);
                self.hint(inner);
            }
        }
    }

    fn presentation(&mut self, p: &Presentation) {
        self.hint(&p.value);
        self.len(p.fields.len());
        for f in &p.fields {
            self.hint(f);
        }
    }

    fn field_ty(&mut self, f: &FieldTy) {
        self.ensure(15);
        match f {
            FieldTy::Scalar(s) => {
                self.u8_u(0);
                self.scalar_u(*s);
            }
            FieldTy::Vector(v) => {
                self.u8_u(1);
                self.vector_u(*v);
            }
            FieldTy::Inline(id) => {
                self.u8_u(2);
                self.var_u32_u(id.0);
            }
            FieldTy::Box(id) => {
                self.u8_u(3);
                self.var_u32_u(id.0);
            }
            FieldTy::Seq(inner) => {
                self.u8_u(4);
                self.field_ty(inner);
            }
            FieldTy::Columns(inner) => {
                self.u8_u(5);
                self.field_ty(inner);
            }
            FieldTy::Rc(id) => {
                self.u8_u(6);
                self.var_u32_u(id.0);
            }
            FieldTy::Arc(id) => {
                self.u8_u(7);
                self.var_u32_u(id.0);
            }
            FieldTy::RegionRef(id) => {
                self.u8_u(8);
                self.var_u32_u(id.0);
            }
            FieldTy::Array(inner, n) => {
                self.u8_u(9);
                self.field_ty(inner);
                self.ensure(9);
                self.var_u64_u(*n);
            }
            FieldTy::Fn(sig) => {
                self.u8_u(10);
                self.var_u32_u(sig.0);
            }
            FieldTy::OwnFn(sig) => {
                self.u8_u(11);
                self.var_u32_u(sig.0);
            }
            FieldTy::ScopedFn(sig) => {
                self.u8_u(12);
                self.var_u32_u(sig.0);
            }
            FieldTy::View(inner) => {
                self.u8_u(13);
                self.field_ty(inner);
            }
            FieldTy::Handle(h) => {
                self.u8_u(14);
                self.u8_u(*h as u8);
            }
            FieldTy::Map(k, v) => {
                self.u8_u(15);
                self.field_ty(k);
                self.field_ty(v);
            }
            FieldTy::Text => self.u8_u(16),
            FieldTy::FixedSpan(inner) => {
                self.u8_u(17);
                self.field_ty(inner);
            }
            FieldTy::SeqSpan(inner) => {
                self.u8_u(18);
                self.field_ty(inner);
            }
            FieldTy::IndexedSpan(inner) => {
                self.u8_u(19);
                self.field_ty(inner);
            }
            FieldTy::Link(id) => {
                self.u8_u(20);
                self.var_u32_u(id.0);
            }
            FieldTy::Locator(inner) => {
                self.u8_u(21);
                self.field_ty(inner);
            }
            FieldTy::FrozenBytes => self.u8_u(22),
            FieldTy::Shared(id) => {
                self.u8_u(23);
                self.var_u32_u(id.0);
            }
            FieldTy::Dest => self.u8_u(24),
            FieldTy::Writer => self.u8_u(25),
            FieldTy::Code(sig) => {
                self.u8_u(26);
                self.var_u32_u(sig.0);
            }
            FieldTy::Ptr(pt) => {
                self.u8_u(27);
                self.var_u32_u(pt.0);
            }
            FieldTy::Descriptor(sig) => {
                self.u8_u(28);
                self.var_u32_u(sig.0);
            }
            FieldTy::CodeSlot(sig) => {
                self.u8_u(29);
                self.var_u32_u(sig.0);
            }
        }
    }

    fn pointee(&mut self, pt: &Pointee) {
        self.ensure(12);
        match pt {
            Pointee::Place(p) => {
                self.u8_u(0);
                self.place_ty_u(*p);
            }
            Pointee::Node(f) => {
                self.u8_u(1);
                self.field_ty(f);
            }
            Pointee::Env(t) => {
                self.u8_u(2);
                self.var_u32_u(t.0);
            }
            Pointee::Storage(f) => {
                self.u8_u(3);
                self.field_ty(f);
            }
            Pointee::Static(d) => {
                self.u8_u(4);
                self.var_u32_u(d.0);
            }
            Pointee::Function(s) => {
                self.u8_u(5);
                self.var_u32_u(s.0);
            }
            Pointee::Descriptor(s) => {
                self.u8_u(6);
                self.var_u32_u(s.0);
            }
            Pointee::Pack(s) => {
                self.u8_u(7);
                self.var_u32_u(s.0);
            }
            Pointee::PackSlot(s) => {
                self.u8_u(8);
                self.var_u32_u(s.0);
            }
            Pointee::PackEntry(s) => {
                self.u8_u(9);
                self.var_u32_u(s.0);
            }
            Pointee::Token(kind) => {
                self.u8_u(10);
                match *kind {
                    TokenKind::Region => self.u8_u(0),
                    TokenKind::RegionEntry => self.u8_u(1),
                    TokenKind::Writer => self.u8_u(2),
                    TokenKind::Dest => self.u8_u(3),
                    TokenKind::Context => self.u8_u(4),
                    TokenKind::Handle(h) => {
                        self.u8_u(5);
                        self.u8_u(h as u8);
                    }
                    TokenKind::NoStorage => self.u8_u(6),
                    TokenKind::Env => self.u8_u(7),
                }
            }
        }
    }

    fn fields(&mut self, fields: &[Field]) {
        self.len(fields.len());
        for f in fields {
            self.str(&f.name);
            self.field_ty(&f.ty);
        }
    }

    fn shape(&mut self, s: &Shape) {
        self.str(&s.name);
        self.presentation(&s.presentation);
        self.ensure(10);
        match s.repr {
            Repr::Own => self.u8_u(0),
            Repr::Resource => self.u8_u(1),
            Repr::Region => self.u8_u(2),
            Repr::Compact(w) => {
                self.u8_u(3);
                self.u8_u(match w {
                    Width::U16 => 0,
                    Width::U32 => 1,
                    Width::U64 => 2,
                });
            }
            Repr::Scoped => self.u8_u(4),
        }
        match s.carried {
            Carried::Address => self.u8_u(0),
            Carried::Value(ty) => {
                self.u8_u(1);
                self.ty_u(ty);
            }
            Carried::Nothing => self.u8_u(2),
        }
        match &s.body {
            ShapeBody::Record(fields) => {
                self.ensure(1);
                self.u8_u(0);
                self.fields(fields);
            }
            ShapeBody::Variant(cases) => {
                self.ensure(10);
                self.u8_u(1);
                self.var_u64_u(cases.len() as u64);
                for c in cases {
                    self.str(&c.name);
                    self.fields(&c.fields);
                }
            }
        }
        self.ensure(36);
        self.opt_u32_u(s.finalizer.map(|f| f.0));
        self.opt_u32_u(s.clone.map(|f| f.0));
        self.opt_u32_u(s.codec.map(|f| f.0));
        self.opt_u32_u(s.key_codec.map(|f| f.0));
        self.var_u64_u(s.grant);
        self.bool_u(s.send);
        match &s.held {
            None => self.u8_u(0),
            Some(held) => {
                self.u8_u(1);
                self.field_ty(held);
            }
        }
    }

    fn signature(&mut self, sig: &Signature) {
        self.ensure(
            9 + sig.params.len() * 10
                + 9
                + sig.results.len() * 6
                + 6
                + 9
                + sig.anchors.len() * 5
                + 1,
        );
        self.var_u64_u(sig.params.len() as u64);
        for p in &sig.params {
            match *p {
                Param::Value(t) => {
                    self.u8_u(0);
                    self.ty_u(t);
                }
                Param::Address { place, loan } => {
                    self.u8_u(1);
                    self.place_ty_u(place);
                    self.u8_u(loan as u8);
                }
            }
        }
        self.var_u64_u(sig.results.len() as u64);
        for &r in &sig.results {
            self.ty_u(r);
        }
        self.opt_u32_u(sig.dest.map(|d| d.0));
        self.var_u64_u(sig.anchors.len() as u64);
        for &a in &sig.anchors {
            self.var_u32_u(a);
        }
        self.bool_u(sig.never);
    }

    fn instance_key(&mut self, k: &InstanceKey) {
        self.def_path(&k.definition);
        self.ensure(9 + k.arguments.len() * 5);
        self.var_u64_u(k.arguments.len() as u64);
        for &a in &k.arguments {
            self.var_u32_u(a.0);
        }
        self.len(k.dictionaries.len());
        for d in &k.dictionaries {
            self.str(d);
        }
    }

    fn body(&mut self, b: &Body) {
        // callable_parameters
        self.ensure(9 + b.callable_parameters.len() * 5);
        self.var_u64_u(b.callable_parameters.len() as u64);
        for &v in &b.callable_parameters {
            self.var_u32_u(v.0);
        }
        // values
        self.ensure(9 + b.values.len() * 6);
        self.var_u64_u(b.values.len() as u64);
        for &t in &b.values {
            self.ty_u(t);
        }
        // slots
        self.ensure(9 + b.slots.len() * 8);
        self.var_u64_u(b.slots.len() as u64);
        for &s in &b.slots {
            self.place_ty_u(s);
        }
        // addresses
        self.ensure(9 + b.addresses.len() * 24);
        self.var_u64_u(b.addresses.len() as u64);
        for a in &b.addresses {
            match a.base {
                AddressBase::Slot(s) => {
                    self.u8_u(0);
                    self.var_u32_u(s.0);
                }
                AddressBase::Value(v) => {
                    self.u8_u(1);
                    self.var_u32_u(v.0);
                }
                AddressBase::Address(id) => {
                    self.u8_u(2);
                    self.var_u32_u(id.0);
                }
            }
            self.pool_range_u(a.steps);
            self.place_ty_u(a.ty);
        }
        // blocks
        self.ensure(9 + b.blocks.len() * 38);
        self.var_u64_u(b.blocks.len() as u64);
        for blk in &b.blocks {
            self.pool_range_u(blk.params);
            self.pool_range_u(blk.insts);
            self.opt_anchor_u(blk.anchor);
            self.bool_u(blk.decision);
        }
        // terminators
        self.ensure(9 + b.terminators.len() * 24);
        self.var_u64_u(b.terminators.len() as u64);
        for term in &b.terminators {
            match term {
                Terminator::Jump(e) => {
                    self.u8_u(0);
                    self.var_u32_u(e.0);
                }
                Terminator::Branch { condition, yes, no } => {
                    self.u8_u(1);
                    self.var_u32_u(condition.0);
                    self.var_u32_u(yes.0);
                    self.var_u32_u(no.0);
                }
                Terminator::Switch {
                    value,
                    arms,
                    otherwise,
                } => {
                    self.u8_u(2);
                    self.var_u32_u(value.0);
                    self.pool_range_u(*arms);
                    self.var_u32_u(otherwise.0);
                }
                Terminator::Return(vals) => {
                    self.u8_u(3);
                    self.pool_range_u(*vals);
                }
                Terminator::Unreachable => self.u8_u(4),
                Terminator::Raise { cause, cleanup } => {
                    self.u8_u(5);
                    match *cause {
                        RaiseCause::Unwrap(a) => {
                            self.u8_u(0);
                            self.opt_u32_u(a.map(|id| id.0));
                        }
                        RaiseCause::Bounds => self.u8_u(1),
                        RaiseCause::Fail(a) => {
                            self.u8_u(2);
                            self.var_u32_u(a.0);
                        }
                        RaiseCause::Assert {
                            text,
                            left,
                            right,
                            op,
                        } => {
                            self.u8_u(3);
                            self.var_u32_u(text.0);
                            self.var_u32_u(left.0);
                            self.var_u32_u(right.0);
                            self.u8_u(op as u8);
                        }
                        RaiseCause::Capacity {
                            requested,
                            available,
                        } => {
                            self.u8_u(4);
                            self.var_u32_u(requested.0);
                            self.var_u32_u(available.0);
                        }
                    }
                    self.opt_u32_u(cleanup.map(|id| id.0));
                }
                Terminator::Propagate => self.u8_u(6),
            }
        }
        // insts
        self.ensure(9 + b.insts.len() * 12);
        self.var_u64_u(b.insts.len() as u64);
        for inst in &b.insts {
            self.inst(inst);
        }
        // inst_anchors
        self.ensure(9 + b.inst_anchors.len() * 16);
        self.var_u64_u(b.inst_anchors.len() as u64);
        for &a in &b.inst_anchors {
            self.opt_anchor_u(a);
        }
        // calls
        self.len(b.calls.len());
        for c in &b.calls {
            self.ensure(40);
            match c.callee {
                Callee::Direct(f) => {
                    self.u8_u(0);
                    self.var_u32_u(f.0);
                }
                Callee::Indirect(v) => {
                    self.u8_u(1);
                    self.var_u32_u(v.0);
                }
                Callee::PackExport(v) => {
                    self.u8_u(2);
                    self.var_u32_u(v.0);
                }
                Callee::Runtime(op) => {
                    self.u8_u(3);
                    self.serde_fallback(&op);
                    self.ensure(34);
                }
                Callee::Closure(a) => {
                    self.u8_u(4);
                    self.var_u32_u(a.0);
                }
            }
            self.var_u32_u(c.signature.0);
            self.pool_range_u(c.args);
            self.pool_range_u(c.results);
            self.opt_u32_u(c.fail.map(|id| id.0));
            self.bool_u(c.cold);
        }
        // edges
        self.ensure(9 + b.edges.len() * 16);
        self.var_u64_u(b.edges.len() as u64);
        for e in &b.edges {
            self.var_u32_u(e.target.0);
            self.pool_range_u(e.args);
            self.bool_u(e.cold);
        }
        // pools.values
        self.ensure(9 + b.pools.values.len() * 5);
        self.var_u64_u(b.pools.values.len() as u64);
        for &v in &b.pools.values {
            self.var_u32_u(v.0);
        }
        // pools.steps
        self.ensure(9 + b.pools.steps.len() * 11);
        self.var_u64_u(b.pools.steps.len() as u64);
        for &s in &b.pools.steps {
            self.step_u(s);
        }
        // pools.args
        self.ensure(9 + b.pools.args.len() * 6);
        self.var_u64_u(b.pools.args.len() as u64);
        for &a in &b.pools.args {
            self.arg_u(a);
        }
        // pools.arms
        self.ensure(9 + b.pools.arms.len() * 14);
        self.var_u64_u(b.pools.arms.len() as u64);
        for arm in &b.pools.arms {
            self.var_u64_u(arm.value);
            self.var_u32_u(arm.edge.0);
        }
        // compact_roots
        self.ensure(9 + b.compact_roots.len() * 6);
        self.var_u64_u(b.compact_roots.len() as u64);
        for r in &b.compact_roots {
            self.var_u32_u(r.ty.0);
            self.u8_u(r.width);
        }
    }

    fn module(&mut self, m: &Module) {
        // items
        self.len(m.items.len());
        for item in &m.items {
            self.def_path(item);
        }
        // types
        self.len(m.types.len());
        for shape in &m.types {
            self.shape(shape);
        }
        // statics
        self.len(m.statics.len());
        for s in &m.statics {
            match s {
                Static::Bytes { align, bytes } => {
                    self.ensure(6);
                    self.u8_u(0);
                    self.var_u32_u(*align);
                    // Vec<u8> serializes as seq of u8 (varint len + raw bytes).
                    self.bytes(bytes);
                }
                Static::Aggregate { .. } => self.serde_fallback(s),
                Static::Computed { ty, constant } => {
                    self.ensure(1);
                    self.u8_u(2);
                    self.field_ty(ty);
                    self.def_path(constant);
                }
            }
        }
        // signatures
        self.len(m.signatures.len());
        for sig in &m.signatures {
            self.signature(sig);
        }
        // pointees
        self.len(m.pointees.len());
        for pt in &m.pointees {
            self.pointee(pt);
        }
        // instances
        self.len(m.instances.len());
        for key in &m.instances {
            self.instance_key(key);
        }
        // functions
        self.len(m.functions.len());
        for f in &m.functions {
            self.ensure(11);
            self.var_u32_u(f.instance.0);
            self.var_u32_u(f.signature.0);
            match &f.body {
                None => self.u8_u(0),
                Some(b) => {
                    self.u8_u(1);
                    self.body(b);
                }
            }
            self.ensure(3);
            self.bool_u(f.versioned);
            self.bool_u(f.cold);
            self.bool_u(f.pack_export);
        }
        // placement_targets
        self.len(m.placement_targets.len());
        for (&k, v) in &m.placement_targets {
            self.ensure(14 + v.len() * 5);
            self.var_u32_u(k.0);
            self.var_u64_u(v.len() as u64);
            for &id in v {
                self.var_u32_u(id.0);
            }
        }
        // code_variants
        self.len(m.code_variants.len());
        if !m.code_variants.is_empty() {
            for (k, v) in &m.code_variants {
                self.ensure(5);
                self.var_u32_u(k.0);
                self.serde_fallback(v);
            }
        }
        // step_free
        self.len(m.step_free.len());
        if !m.step_free.is_empty() {
            for (k, v) in &m.step_free {
                self.ensure(5);
                self.var_u32_u(k.0);
                self.serde_fallback(v);
            }
        }
    }

    fn debug_binding(&mut self, b: &DebugBinding) {
        self.str(&b.name);
        self.str(&b.ty);
        self.ensure(38);
        match b.location {
            None => self.u8_u(0),
            Some(DebugLocation::Value(v)) => {
                self.u8_u(1);
                self.u8_u(0);
                self.var_u32_u(v.0);
            }
            Some(DebugLocation::Address(a)) => {
                self.u8_u(1);
                self.u8_u(1);
                self.var_u32_u(a.0);
            }
        }
        self.anchor_u(b.declared);
        self.anchor_u(b.scope);
    }

    fn debug_rows_slice(&mut self, rows: &[&DebugRows]) {
        self.len(rows.len());
        for r in rows {
            self.ensure(9 + r.statements.len() * 15);
            self.var_u64_u(r.statements.len() as u64);
            for &a in &r.statements {
                self.anchor_u(a);
            }
            self.len(r.bindings.len());
            for b in &r.bindings {
                self.debug_binding(b);
            }
        }
    }
}

impl Drop for FastVec<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

#[path = "compact_encode_inst.rs"]
mod inst;

#[cfg(test)]
#[path = "compact_encode_tests.rs"]
mod tests;
