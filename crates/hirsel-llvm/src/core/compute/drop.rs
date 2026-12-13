//! The module's drop functions and the closing unit's direct dispatch.
//!
//! The runtime's worklist (`drop.h`) runs every item kind but `TYPED` itself. A
//! `TYPED` item names a number, and `hirsel_drop_dispatch` calls the one drop
//! function that number names, by symbol. Numbers below the module's type count
//! are type numbers: their function drops the one value of that type at the
//! address. The element, map-entry and column-row numbers follow, in that order;
//! their functions drop element `index` of the range the item covers. A drop
//! function reads guest memory, pushes items and returns; it never runs user
//! code, so the worklist keeps constant stack. A type with a finalizer returns
//! the hook's step entry, and its fields drop after the hook, under a number of
//! their own that follows the column rows.

use super::close::Unit;
use super::dform::{self, Code};
use super::*;
use hirsel_core_layout::{Encoding, FieldTy, Handle, TypeRef, compute_rt};

/// `(i32 drop_frame, i32 address, i64 index, i64 limit) -> i32`, the hook to run
/// next or 0.
fn drop_signature() -> FnSig {
    FnSig::plain(Type::I32, [Type::I32, Type::I32, Type::I64, Type::I64])
}

const DISPATCH: &str = "hirsel_drop_dispatch";
const STOP: Label = Label::plain("stop");
const DONE: Label = Label::plain("done");

fn kind(name: &str) -> u64 {
    compute_rt::DROP_KINDS
        .iter()
        .position(|k| *k == name)
        .unwrap_or_else(|| panic!("{name} is no drop kind")) as u64
}

fn intern<T: PartialEq + Clone>(list: &mut Vec<T>, x: &T) -> usize {
    list.iter().position(|e| e == x).unwrap_or_else(|| {
        list.push(x.clone());
        list.len() - 1
    })
}

#[derive(Default)]
struct Plan {
    types: BTreeSet<TypeRef>,
    elements: Vec<FieldTy>,
    maps: Vec<(FieldTy, FieldTy)>,
    rows: Vec<FieldTy>,
    /// The types with a finalizer and fields: their fields drop after the hook.
    finalized: Vec<TypeRef>,
}

/// The rows of every `seq.truncate` that can reach a hook, in `hook_drops`
/// order: each cuts as one range item of an element drop function, and these
/// lead the element numbers so a partition names one from classification alone.
fn cut_rows(module: &Module, classes: &classify::Classification) -> Vec<FieldTy> {
    let mut rows = Vec::new();
    for &(f, i) in &classes.hook_drops {
        let body = module.functions[f.index()].body.as_ref().unwrap();
        if let Some(t) = hirsel_core_ir::cut_row(&body.insts[i]) {
            intern(&mut rows, &FieldTy::Inline(TypeRef(t.0)));
        }
    }
    rows
}

/// The number of the element drop function a hook-reaching cut of rows `t`
/// runs over its range.
pub(super) fn cut_element(module: &Module, classes: &classify::Classification, t: TypeId) -> u64 {
    let row = FieldTy::Inline(TypeRef(t.0));
    let k = cut_rows(module, classes)
        .iter()
        .position(|e| *e == row)
        .expect("a hook-reaching cut is in hook_drops");
    module.types.len() as u64 + k as u64
}

impl Plan {
    fn of(input: &Input<'_>, classes: &classify::Classification) -> Lower<Self> {
        let mut plan = Self {
            elements: cut_rows(input.module, classes),
            ..Self::default()
        };
        for row in plan.elements.clone() {
            plan.visit_field(input, &row)?;
        }
        let functions = &input.module.functions;
        for body in super::live(input, classes)
            .iter()
            .filter_map(|f| functions[f.index()].body.as_ref())
        {
            for inst in &body.insts {
                if let Some(ty) = super::dropped(input.module, body, inst) {
                    plan.visit_type(input, ty)?;
                }
            }
        }
        Ok(plan)
    }

    fn visit_type(&mut self, input: &Input<'_>, t: TypeRef) -> Lower<()> {
        let (module, recipes) = (input.module, input.recipes);
        if !needs_drop(module, recipes, TypeId(t.0)) || !self.types.insert(t) {
            return Ok(());
        }
        // A hook is reached only through the frame protocol; classification
        // makes every drop that can reach one a transfer.
        if module.types[t.index()].finalizer.is_some() && recipes[t.index()].drop.is_some() {
            self.finalized.push(t);
        }
        if let Some(drop) = &recipes[t.index()].drop {
            if !matches!(recipes[t.index()].layout, Layout::Fixed(_)) {
                return Err(Lowering("compact drop recipe".into()));
            }
            for field in drop.fields.iter().flatten() {
                self.visit_field(input, &field.ty)?;
            }
        }
        Ok(())
    }

    fn visit_field(&mut self, input: &Input<'_>, field: &FieldTy) -> Lower<()> {
        let types = &input.module.types;
        match field {
            FieldTy::Inline(t) | FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) => {
                self.visit_type(input, *t)
            }
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                if hirsel_core_layout::terminal(types, input.recipes, field) =>
            {
                Ok(())
            }
            FieldTy::Seq(elem) | FieldTy::Array(elem, _) => {
                intern(&mut self.elements, elem.as_ref());
                self.visit_field(input, elem)
            }
            FieldTy::Columns(row) => {
                intern(&mut self.rows, row.as_ref());
                for column in hirsel_core_layout::columns(types, row) {
                    self.visit_field(input, column)?;
                }
                Ok(())
            }
            FieldTy::Map(k, v) => {
                intern(&mut self.maps, &(k.as_ref().clone(), v.as_ref().clone()));
                self.visit_field(input, k)?;
                self.visit_field(input, v)
            }
            field => match Self::inert(field, input.profile.packet_fixture) {
                Some(_) => Ok(()),
                None => unreachable!("{field:?} is walked above"),
            },
        }
    }

    /// A field the worklist does not descend into: `Some` of the item kind the
    /// runtime runs for it, or `Some(None)` when nothing is dropped. An absent
    /// leaf has no value in a compute module, so it drops nothing.
    fn inert(field: &FieldTy, packet_fixture: bool) -> Option<Option<&'static str>> {
        Some(match field {
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Ptr(_)
            | FieldTy::BorrowMut(_)
            | FieldTy::Descriptor(_)
            | FieldTy::CodeSlot(_)
            | FieldTy::Fn(_)
            | FieldTy::RegionRef(_)
            | FieldTy::SealedBuilder(_)
            | FieldTy::Locator(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Code(_)
            | FieldTy::View(_)
            | FieldTy::Mut(_)
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_)
            | FieldTy::Link(_)
            | FieldTy::Text
            | FieldTy::Shared(_) => None,
            FieldTy::Handle(handle) if !compute_rt::present(*handle, packet_fixture) => None,
            FieldTy::Handle(Handle::Causes) => Some("CAUSES"),
            FieldTy::Handle(Handle::Media) => Some("PACKET_OWNER"),
            FieldTy::Handle(Handle::Secret) => Some("PACKET_GRANT"),
            FieldTy::Handle(other) => unreachable!("{other:?} is no present leaf"),
            FieldTy::FrozenBytes => Some("FROZEN_BYTES"),
            FieldTy::OwnFn(_) => Some("OWN_FN"),
            FieldTy::Inline(_)
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Seq(_)
            | FieldTy::Columns(_)
            | FieldTy::Array(..)
            | FieldTy::Map(..) => return None,
        })
    }
}

struct Drops<'a> {
    input: &'a Input<'a>,
    frame: &'a dform::Plan,
    plan: Plan,
    /// The first element, map-entry, column-row and finalized-fields numbers.
    elements: u64,
    maps: u64,
    rows: u64,
    fields: u64,
}

impl Drops<'_> {
    fn mem(&self) -> u64 {
        self.input.profile.memory_bytes.min(u64::from(u32::MAX))
    }

    fn size(&self, field: &FieldTy) -> u64 {
        PHYSICAL
            .held_size(
                &self.input.module.types,
                self.input.recipes,
                Repr::Own,
                field,
            )
            .0
    }

    fn numbers(&self) -> Vec<u64> {
        let plan = &self.plan;
        plan.types
            .iter()
            .map(|t| u64::from(t.0))
            .chain((0..plan.elements.len() as u64).map(|i| self.elements + i))
            .chain((0..plan.maps.len() as u64).map(|i| self.maps + i))
            .chain((0..plan.rows.len() as u64).map(|i| self.rows + i))
            .chain((0..plan.finalized.len() as u64).map(|i| self.fields + i))
            .collect()
    }

    /// Stops unless `n` bytes at `p` lie in memory.
    fn within(&self, c: &mut Code<'_>, p: &Value, n: u64) {
        let ok = Label::new("in", c.counter());
        let mem = self.mem();
        if n > mem {
            c.br(STOP);
        } else {
            let out = c.cmp(Predicate::Ugt, &Type::I64, p, &int(mem - n));
            c.cond(&out, STOP, ok);
        }
        c.block(ok);
    }

    fn load(&self, c: &mut Code<'_>, t: &Type, p: &Value, n: u64) -> Value {
        self.within(c, p, n);
        let at = c.cast(Cast::IntToPtr, &Type::I64, p, &Type::Ptr);
        let x = c.load(t, &at, 1);
        c.coerce(&x, t, &Type::I64)
    }

    /// Element `index` at `stride` from `base`, stopping unless all of it lies
    /// in memory (so every field address within it fits an `i32`).
    fn element(&self, c: &mut Code<'_>, base: &Value, stride: u64) -> Value {
        let index: Value = Local::Param(2).into();
        if stride == 0 {
            return base.clone();
        }
        let mem = int(self.mem());
        let high = c.cmp(Predicate::Ugt, &Type::I64, base, &mem);
        let room = c.bin(Binary::Sub, &Type::I64, &mem, base);
        let room = c.bin(Binary::UDiv, &Type::I64, &room, &int(stride));
        let far = c.cmp(Predicate::Uge, &Type::I64, &index, &room);
        let out = c.bin(Binary::Or, &Type::I1, &high, &far);
        let ok = Label::new("in", c.counter());
        c.cond(&out, STOP, ok);
        c.block(ok);
        let by = c.bin(Binary::Mul, &Type::I64, &index, &int(stride));
        c.bin(Binary::Add, &Type::I64, base, &by)
    }

    fn push(
        &self,
        c: &mut Code<'_>,
        kind_name: &str,
        aux: u64,
        at: &Value,
        index: u64,
        limit: u64,
    ) {
        c.rt(
            "hirsel_rt_drop_push",
            &[
                (Local::Param(0).into(), Type::I32),
                (int(kind(kind_name)), Type::I32),
                (int(aux), Type::I32),
                (at.clone(), Type::I64),
                (int(index), Type::I64),
                (int(limit), Type::I64),
            ],
        );
    }

    fn offset(c: &mut Code<'_>, p: &Value, n: u64) -> Value {
        if n == 0 {
            p.clone()
        } else {
            c.bin(Binary::Add, &Type::I64, p, &int(n))
        }
    }

    fn push_field(&self, c: &mut Code<'_>, field: &FieldTy, at: &Value) -> Lower<()> {
        let (types, recipes) = (&self.input.module.types, self.input.recipes);
        let plan = &self.plan;
        let element = |e: &FieldTy| plan.elements.iter().position(|x| x == e).unwrap() as u64;
        match field {
            FieldTy::Inline(t) => {
                if plan.types.contains(t) {
                    self.push(c, "TYPED", u64::from(t.0), at, 0, 0);
                }
            }
            FieldTy::Box(t) => self.push(c, "BOX", u64::from(t.0), at, 0, 0),
            FieldTy::Rc(t) | FieldTy::Arc(t) => self.push(c, "COUNTED", u64::from(t.0), at, 0, 0),
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                if hirsel_core_layout::terminal(types, recipes, field) =>
            {
                self.push(c, "FREE_SEQ", 0, at, 0, 0)
            }
            FieldTy::Seq(e) => self.push(c, "SEQ_START", self.elements + element(e), at, 0, 0),
            FieldTy::Array(e, count) => {
                if *count > 0 {
                    self.push(c, "TYPED", self.elements + element(e), at, 0, *count);
                }
            }
            FieldTy::Columns(row) => {
                let n = plan.rows.iter().position(|r| r == row.as_ref()).unwrap() as u64;
                self.push(c, "COLUMNS_START", self.rows + n, at, 0, 0)
            }
            FieldTy::Map(k, v) => {
                let n = plan
                    .maps
                    .iter()
                    .position(|(ek, ev)| ek == k.as_ref() && ev == v.as_ref())
                    .unwrap() as u64;
                self.push(c, "MAP_START", self.maps + n, at, 0, 0)
            }
            field => match Plan::inert(field, self.input.profile.packet_fixture) {
                Some(Some(kind)) => self.push(c, kind, 0, at, 0, 0),
                Some(None) => {}
                None => unreachable!("{field:?} is pushed above"),
            },
        }
        Ok(())
    }

    /// Pushes the fields of `t`'s value at `at`, last field first so that the
    /// first drops first; a variant's fields are those of its current case.
    fn push_fields(&self, c: &mut Code<'_>, t: TypeRef, at: &Value) -> Lower<()> {
        let recipe = &self.input.recipes[t.index()];
        let Some(drop) = &recipe.drop else {
            return Ok(());
        };
        let Layout::Fixed(layout) = &recipe.layout else {
            return Err(Lowering("compact drop recipe".into()));
        };
        self.within(c, at, layout.size);
        if drop.fields.len() == 1 {
            for field in drop.fields[0].iter().rev() {
                let p = Self::offset(c, at, field.offset);
                self.push_field(c, &field.ty, &p)?;
            }
            return Ok(());
        }
        let tag = layout
            .tag
            .ok_or_else(|| Lowering("variant drop recipe without a tag".into()))?;
        let wt = Type::Int(8 * tag.width as u32);
        let p = Self::offset(c, at, tag.offset);
        let word = self.load(c, &wt, &p, tag.width);
        let case = match tag.encoding {
            Encoding::Direct => word,
            Encoding::Niche {
                dataful,
                first,
                last,
                start,
            } => {
                let rel = c.bin(Binary::Sub, &Type::I64, &word, &int(start));
                let rel = if tag.width < 8 {
                    let narrow = c.cast(Cast::Trunc, &Type::I64, &rel, &wt);
                    c.zext(&wt, &narrow, &Type::I64)
                } else {
                    rel
                };
                let inside = c.cmp(Predicate::Ule, &Type::I64, &rel, &int(last - first));
                let case = c.bin(Binary::Add, &Type::I64, &rel, &int(first));
                c.select(&Type::I64, &inside, &case, &int(dataful))
            }
        };
        let n = c.counter();
        let after = Label::new("cased", n);
        let arms: Vec<(i128, Label)> = (0..drop.fields.len())
            .map(|k| {
                let label = Label {
                    edge: k as u32,
                    ..Label::new("case", n)
                };
                (k as i128, label)
            })
            .collect();
        c.effect(Operation::Switch(&Type::I64, &case, after, &arms));
        for (fields, (_, label)) in drop.fields.iter().zip(&arms) {
            c.block(*label);
            for field in fields.iter().rev() {
                let p = Self::offset(c, at, field.offset);
                self.push_field(c, &field.ty, &p)?;
            }
            c.br(after);
        }
        c.block(after);
        Ok(())
    }

    /// A finalized value's end: its fields drop after the hook, which runs next
    /// on `value` with the resource's grant as payer, as the worklist's
    /// `DROP_FIELDS` item does.
    fn hook(
        &self,
        c: &mut Code<'_>,
        t: TypeRef,
        hook: FuncId,
        value: &Value,
        resource: bool,
    ) -> Lower<()> {
        if let Some(k) = self.plan.finalized.iter().position(|&f| f == t) {
            self.push(c, "TYPED", self.fields + k as u64, value, 0, 0);
        }
        c.rt(
            "hirsel_rt_drop_hook",
            &[
                (Local::Param(0).into(), Type::I32),
                (value.clone(), Type::I64),
                (int(i64::from(resource)), Type::I32),
            ],
        );
        let step = Value::global(self.frame.step_entry(hook));
        let code = c.cast(Cast::PtrToInt, &Type::Ptr, &step, &Type::I32);
        c.effect(Operation::Return(Some((&Type::I32, &code))));
        Ok(())
    }

    /// `Profile::trace`: appends the first `u64` field of resource `t`, whose
    /// block is at `block`, to the trace as its cleanup starts, as Eval's
    /// `Report::trace` records it.
    fn trace(&self, c: &mut Code<'_>, t: TypeRef, block: &Value) {
        let (module, recipes) = (self.input.module, self.input.recipes);
        let hirsel_core_layout::Body::Record(row) = &module.types[t.index()].body else {
            return;
        };
        let Some(i) = row
            .iter()
            .position(|f| f.ty == FieldTy::Scalar(Scalar::U64))
        else {
            return;
        };
        let Layout::Fixed(layout) = &recipes[t.index()].layout else {
            return;
        };
        if !self.input.profile.trace {
            return;
        }
        let p = Self::offset(c, block, layout.offsets[0][i]);
        let id = self.load(c, &Type::I64, &p, 8);
        let count = Value::global(super::TRACE_COUNT);
        let n = c.load(&Type::I32, &count, 4);
        let next = c.bin(Binary::Add, &Type::I32, &n, &int(1));
        c.store(&Type::I32, &next, &count, 4);
        let room = c.cmp(Predicate::Ult, &Type::I32, &n, &int(super::TRACE_CAP));
        let k = c.counter();
        let (record, after) = (Label::new("record", k), Label::new("recorded", k));
        c.cond(&room, record, after);
        c.block(record);
        let n = c.coerce(&n, &Type::I32, &Type::I64);
        let by = c.bin(Binary::Mul, &Type::I64, &n, &int(8));
        let base = Value::global(super::TRACE);
        let base = c.cast(Cast::PtrToInt, &Type::Ptr, &base, &Type::I64);
        let at = c.bin(Binary::Add, &Type::I64, &base, &by);
        let at = c.cast(Cast::IntToPtr, &Type::I64, &at, &Type::Ptr);
        c.store(&Type::I64, &id, &at, 8);
        c.br(after);
        c.block(after);
    }

    fn body(&self, c: &mut Code<'_>, number: u64) -> Lower<()> {
        let module = self.input.module;
        let at = c.coerce(&Local::Param(1).into(), &Type::I32, &Type::I64);
        let plan = &self.plan;
        if number < self.elements {
            let t = TypeRef(number as u32);
            let resource = module.types[t.index()].repr == Repr::Resource;
            // A resource's value is its block; its fields are there.
            let value = if resource {
                let block = self.load(c, &Type::I32, &at, 4);
                self.trace(c, t, &block);
                self.push(c, "FREE_RESOURCE", 0, &block, 0, 0);
                block
            } else {
                at
            };
            if let Some(hook) = module.types[t.index()].finalizer {
                return self.hook(c, t, FuncId(hook.0), &value, resource);
            }
            self.push_fields(c, t, &value)?;
        } else if number >= self.fields {
            let t = self.plan.finalized[(number - self.fields) as usize];
            self.push_fields(c, t, &at)?;
        } else if number < self.maps {
            let e = &plan.elements[(number - self.elements) as usize];
            let stride = self.size(e);
            let p = self.element(c, &at, stride);
            self.push_field(c, e, &p)?;
        } else if number < self.rows {
            let (k, v) = &plan.maps[(number - self.maps) as usize];
            let entry = PHYSICAL.map_entry(&module.types, self.input.recipes, k, v);
            let p = self.element(c, &at, entry.stride);
            let meta = Self::offset(c, &p, entry.meta);
            let meta = self.load(c, &Type::I64, &meta, 8);
            // A removed entry's key and value were dropped when it was removed.
            let removed = c.cmp(Predicate::Eq, &Type::I64, &meta, &int(0));
            let live = Label::new("live", c.counter());
            c.cond(&removed, DONE, live);
            c.block(live);
            // The key drops before the value (SEM-9).
            let value = Self::offset(c, &p, entry.value);
            self.push_field(c, v, &value)?;
            let key = Self::offset(c, &p, entry.key);
            self.push_field(c, k, &key)?;
        } else {
            // A columns item names its carrier: each column is a run of `cap`
            // cells after the one before, rounded up to 8 bytes.
            let row = &plan.rows[(number - self.rows) as usize];
            let data = self.load(c, &Type::I32, &at, 4);
            let cap_at = Self::offset(c, &at, 16);
            let cap = self.load(c, &Type::I64, &cap_at, 8);
            let columns = hirsel_core_layout::columns(&module.types, row);
            let strides: Vec<u64> = columns.iter().map(|col| self.size(col)).collect();
            let mut bases = vec![data];
            for &stride in &strides[..strides.len() - 1] {
                let bytes = c.bin(Binary::Mul, &Type::I64, &cap, &int(stride));
                let bytes = c.bin(Binary::Add, &Type::I64, &bytes, &int(7));
                let bytes = c.bin(Binary::And, &Type::I64, &bytes, &int(!7u64 as i64));
                let next = c.bin(Binary::Add, &Type::I64, bases.last().unwrap(), &bytes);
                bases.push(next);
            }
            // Column 0 drops first (SEM-9).
            for ((column, &stride), base) in columns.iter().zip(&strides).zip(&bases).rev() {
                let p = self.element(c, base, stride);
                self.push_field(c, column, &p)?;
            }
        }
        c.br(DONE);
        Ok(())
    }
}

fn attrs() -> FnAttrs {
    FnAttrs {
        linkage: Linkage::Internal,
        nounwind: true,
        ..FnAttrs::default()
    }
}

/// Every drop function of the module and `hirsel_drop_dispatch`, a switch over
/// their numbers that calls each directly. A number with no function returns 0.
pub(super) fn dispatch(
    input: &Input<'_>,
    frame: &dform::Plan,
    sink: &mut dyn Sink,
    unit: &mut Unit,
) -> Lower<()> {
    let plan = Plan::of(input, &frame.classes)?;
    let elements = input.module.types.len() as u64;
    let maps = elements + plan.elements.len() as u64;
    let rows = maps + plan.maps.len() as u64;
    let fields = rows + plan.rows.len() as u64;
    let drops = Drops {
        input,
        frame,
        plan,
        elements,
        maps,
        rows,
        fields,
    };
    if input.profile.trace {
        for (name, ty) in [
            (super::TRACE, Type::bytes(8 * super::TRACE_CAP)),
            (super::TRACE_COUNT, Type::I32),
        ] {
            sink.global(&Global {
                name: name.into(),
                linkage: Linkage::External,
                constant: false,
                externally_initialized: false,
                ty,
                init: Some(Value::Zero),
                align: 8,
                absolute_symbol: false,
                section: None,
            });
        }
    }
    let numbers = drops.numbers();
    let sig = drop_signature();
    let params: Vec<Local> = (0..4).map(Local::Param).collect();
    for &number in &numbers {
        let minsize = FnAttrs {
            minsize: true,
            ..attrs()
        };
        sink.begin_function(&format!("drop{number}"), &sig, &params, &minsize);
        let mut c = Code {
            sink: &mut *sink,
            unit: &mut *unit,
            next: 0,
        };
        let body = drops.body(&mut c, number);
        c.block(STOP);
        c.rt("hirsel_rt_stop_address", &[]);
        c.br(DONE);
        c.block(DONE);
        c.effect(Operation::Return(Some((&Type::I32, &int(0)))));
        sink.end_function();
        body?;
    }

    let dispatch = FnSig::plain(
        Type::I32,
        [Type::I32, Type::I32, Type::I32, Type::I64, Type::I64],
    );
    let params: Vec<Local> = (0..5).map(Local::Param).collect();
    sink.begin_function(
        DISPATCH,
        &dispatch,
        &params,
        &FnAttrs {
            linkage: Linkage::External,
            ..attrs()
        },
    );
    let mut c = Code {
        sink: &mut *sink,
        unit: &mut *unit,
        next: 0,
    };
    let arms: Vec<(i128, Label)> = numbers
        .iter()
        .enumerate()
        .map(|(k, &n)| (i128::from(n), Label::new("drop", k)))
        .collect();
    c.effect(Operation::Switch(
        &Type::I32,
        &Local::Param(0).into(),
        DONE,
        &arms,
    ));
    let args: Vec<Value> = (1..5).map(|i| Local::Param(i).into()).collect();
    for (&number, (_, label)) in numbers.iter().zip(&arms) {
        c.block(*label);
        let callee = Value::global(format!("drop{number}"));
        let call_attrs = CallAttrs::default();
        let hook = c.emit(Operation::Call(&sig, &callee, &args, &call_attrs));
        c.effect(Operation::Return(Some((&Type::I32, &hook))));
    }
    c.block(DONE);
    c.effect(Operation::Return(Some((&Type::I32, &int(0)))));
    sink.end_function();
    Ok(())
}
