//! Cleanup (FAIL-8, FAIL-12, SEM-9) as one worklist, in constant native stack like
//! native drop glue: a value's depth decides only the worklist's length. Each step
//! pushes what follows it in reverse, and a block's free goes below what it holds, so
//! the order is the recursive walk's: fields in order, each owned block's contents
//! before the block, list rows in order with each row's columns in field order, map
//! entries in insertion order with each key before its value.
use super::*;
use hirsel_core_layout::MapEntry;

enum Work {
    Value(u64, TypeRef),
    Fields(u64, TypeRef),
    SettleResource(u64, usize),
    Release(u64, TypeRef, bool),
    Field(u64, FieldTy),
    /// A list slot is a take before its cleanup (`drop_marked`).
    Marked(u64, usize),
    Free(u64, Option<u64>, Option<u64>, &'static str),
    /// Row `i` of `length` onward, over `(column, base, stride)`.
    Rows(Vec<(FieldTy, u64, u64)>, u64, u64),
    /// Map storage slots from `i` of `slots` onward.
    Entries {
        block: u64,
        slots: u64,
        i: u64,
        e: MapEntry,
        k: FieldTy,
        v: FieldTy,
    },
}

struct Pending<'m> {
    items: Vec<Work>,
    scope: Option<&'m dyn PureScope>,
    reserved: usize,
}

impl Pending<'_> {
    /// Admit the additional live slots before copying traversal state or
    /// touching the value. Keep the high-water lease until this drop finishes.
    fn room(&mut self, extra: usize) -> X<()> {
        let Some(scope) = self.scope else {
            return Ok(());
        };
        let needed = self
            .items
            .len()
            .checked_add(extra)
            .ok_or(Stop::Run(PureStop::Capacity))?;
        if needed > self.reserved {
            scope
                .reserve(PureWorkspace::CleanupSlots(needed - self.reserved))
                .map_err(|_| Stop::Run(PureStop::Capacity))?;
            self.reserved = needed;
            self.items
                .try_reserve_exact(extra)
                .map_err(|_| Stop::Run(PureStop::HostMemory))?;
        }
        Ok(())
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(scope) = self.scope
            && self.reserved != 0
        {
            scope.release(PureWorkspace::CleanupSlots(self.reserved));
        }
    }
}

pub(super) struct CleanupWork<'m> {
    first: Option<Work>,
    work: Pending<'m>,
    pub(super) failed: bool,
}

impl<'m> CleanupWork<'m> {
    fn new(first: Work) -> Self {
        Self {
            first: Some(first),
            work: Pending {
                items: Vec::new(),
                scope: None,
                reserved: 0,
            },
            failed: false,
        }
    }

    pub(super) fn scoped(mut self, scope: Option<&'m dyn PureScope>) -> Self {
        self.work.scope = scope;
        self
    }

    pub(super) fn value(at: u64, ty: TypeRef) -> Self {
        Self::new(Work::Value(at, ty))
    }

    pub(super) fn release(node: u64, ty: TypeRef, shared: bool) -> Self {
        Self::new(Work::Release(node, ty, shared))
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn clean(&mut self, t: &mut Task, mut cleanup: CleanupWork) -> X<bool> {
        while let Some((f, at)) = self.next_finalizer(t, &mut cleanup)? {
            self.count_call(CallKey::Hook(f));
            match self.call(t, f, &[at]) {
                Err(stop @ Stop::Run(_)) => return Err(stop),
                Err(_) => cleanup.failed = true,
                Ok(()) => {}
            }
        }
        Ok(cleanup.failed)
    }

    fn push_fields(&self, work: &mut Pending<'_>, base: u64, ty: TypeRef) -> X<()> {
        let row = match self.fixed(ty).tag {
            Some(_) => self.case_at(base, ty) as usize,
            None => 0,
        };
        let fields = &self.recipes[ty.index()].drop.as_ref().unwrap().fields[row];
        work.room(fields.len())?;
        work.items.extend(
            fields
                .iter()
                .rev()
                .map(|f| Work::Field(base + f.offset, f.ty.clone())),
        );
        Ok(())
    }

    pub(super) fn next_finalizer(
        &mut self,
        t: &mut Task,
        cleanup: &mut CleanupWork,
    ) -> X<Option<(FuncId, u64)>> {
        let work = &mut cleanup.work;
        while let Some(item) = cleanup.first.take().or_else(|| work.items.pop()) {
            if let Some(scope) = work.scope {
                scope
                    .admit(PureOperation::Cleanup)
                    .map_err(|_| Stop::Run(PureStop::Enclosing))?;
            }
            match item {
                Work::Value(at, ty) => {
                    if self.recipes[ty.index()].drop.is_none() {
                        continue;
                    }
                    if self.is_resource(ty) {
                        let blk = self.load(at, 8);
                        let b = split(blk).0;
                        let finalizer = self.shape(ty).finalizer;
                        if let Some(f) = finalizer {
                            self.host
                                .admit_operation(PureOperation::Enter(FuncId(f.0)))?;
                        }
                        work.room(2 + usize::from(finalizer.is_some()))?;
                        if let Some(f) = finalizer {
                            H::prepare_finalizer(self, t, FuncId(f.0))?;
                        }
                        // Report::trace names a declared u64 field, never carrier/pointer bytes.
                        if self.trace.is_some()
                            && let Shaped::Record(fields) = &self.shape(ty).body
                            && let Some(i) = fields
                                .iter()
                                .position(|f| f.ty == FieldTy::Scalar(Scalar::U64))
                        {
                            let offset = self.fixed(ty).offsets[0][i];
                            let word = self.load(blk + offset, 8);
                            self.trace.as_mut().unwrap().push(word);
                        }
                        let storage = self.recipes[ty.index()]
                            .logical_size
                            .expect("resource storage");
                        let charge = charge::resource(storage, self.shape(ty).grant);
                        work.items.push(Work::Free(blk, charge, None, "a resource"));
                        work.items.push(Work::Fields(blk, ty));
                        if let Some(f) = finalizer {
                            let resource = self.mem[b].res.as_ref().expect("a resource block");
                            let (grant, creator) = (resource.grant, resource.creator);
                            let payer = self.mem[b].limit.clone().expect("charged");
                            let g = Limit::new(grant, Some(payer.clone()), self.host.current());
                            t.limits.push(g);
                            t.obligations.push(Some(Cell {
                                limit: payer,
                                amount: charge::CAUSE_CELL,
                                resource: true,
                            }));
                            work.items.push(Work::SettleResource(blk, creator));
                            return Ok(Some((FuncId(f.0), blk)));
                        }
                        continue;
                    }
                    if let Some(f) = self.shape(ty).finalizer {
                        self.host
                            .admit_operation(PureOperation::Enter(FuncId(f.0)))?;
                        work.room(1)?;
                        H::prepare_finalizer(self, t, FuncId(f.0))?;
                        work.items.push(Work::Fields(at, ty));
                        return Ok(Some((FuncId(f.0), at)));
                    }
                    self.push_fields(work, at, ty)?;
                }
                Work::Fields(at, ty) => self.push_fields(work, at, ty)?,
                Work::SettleResource(blk, creator) => {
                    let b = split(blk).0;
                    // FAIL-10: a used resource cell left with a chain; a cell an isolate
                    // installed in its place (unused) is refunded now.
                    let used = match t.obligations.pop().expect("the finalizer's obligation") {
                        Some(c) if c.resource => false,
                        Some(c) => {
                            self.refund(c.limit, c.amount);
                            true
                        }
                        None => true,
                    };
                    self.end_limit(t.limits.pop().unwrap(), Some(creator));
                    let res = self.mem[b].res.as_mut().unwrap();
                    res.settled = true;
                    res.cell_used |= used;
                }
                Work::Release(node, ty, shared) => {
                    if !shared {
                        self.edge(node, &FieldTy::Rc(ty), "a counted node");
                    }
                    let count = self.load(node, 8) - 1;
                    if count == 0 {
                        work.room(2)?;
                    }
                    self.store(node, 8, count);
                    if !shared && self.mem[split(node).0].counted == Some(Counted::Arc) {
                        self.event(ARC_RELEASE, 0, u64::from(count == 0));
                    }
                    if count == 0 {
                        let (charge, what) = if shared {
                            (charge::shared(self.logical(ty)), "a shared node")
                        } else {
                            (charge::counted(self.logical(ty)), "a counted node")
                        };
                        work.items.push(Work::Free(node, charge, None, what));
                        work.items.push(Work::Value(node + 8, ty));
                    }
                }
                Work::Field(at, ty) => cleanup.failed |= self.clean_field(t, work, at, &ty)?,
                Work::Marked(at, size) => self.drop_marked(at, size),
                Work::Free(p, charge, size, what) => self.free_as(p, charge, size, what),
                Work::Rows(columns, i, length) => {
                    if i == length {
                        continue;
                    }
                    work.room(1 + 2 * columns.len())?;
                    let row: Vec<_> = columns
                        .iter()
                        .rev()
                        .flat_map(|(column, base, stride)| {
                            let at = base + i * stride;
                            [
                                Work::Field(at, column.clone()),
                                Work::Marked(at, *stride as usize),
                            ]
                        })
                        .collect();
                    work.items.push(Work::Rows(columns, i + 1, length));
                    work.items.extend(row);
                }
                Work::Entries {
                    block,
                    slots,
                    mut i,
                    e,
                    k,
                    v,
                } => {
                    // SEM-5: removed entries (state 0) were cleaned by `map.remove`.
                    while i < slots && self.load(block + i * e.stride + e.meta, 8) == 0 {
                        i += 1;
                    }
                    if i == slots {
                        continue;
                    }
                    work.room(3)?;
                    let entry = block + i * e.stride;
                    let (key, value) = (
                        Work::Field(entry + e.key, k.clone()),
                        Work::Field(entry + e.value, v.clone()),
                    );
                    work.items.push(Work::Entries {
                        block,
                        slots,
                        i: i + 1,
                        e,
                        k,
                        v,
                    });
                    work.items.push(value);
                    work.items.push(key);
                }
            }
        }
        Ok(None)
    }

    fn clean_field(
        &mut self,
        t: &mut Task,
        work: &mut Pending<'_>,
        at: u64,
        ty: &FieldTy,
    ) -> X<bool> {
        match ty {
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Ptr(_)
            | FieldTy::Descriptor(_)
            | FieldTy::CodeSlot(_)
            | FieldTy::Fn(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Locator(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::View(_)
            | FieldTy::Handle(Handle::Capability) => {}
            FieldTy::Inline(x) => {
                work.room(1)?;
                work.items.push(Work::Value(at, *x));
            }
            // SEM-9: an inline array is cleaned from index 0 up.
            FieldTy::Array(e, n) => {
                work.room(usize::try_from(*n).map_err(|_| Stop::Run(PureStop::Capacity))?)?;
                let stride = self.stride(e);
                work.items.extend(
                    (0..*n)
                        .rev()
                        .map(|i| Work::Field(at + i * stride, (**e).clone())),
                );
            }
            FieldTy::Box(x) => {
                work.room(2)?;
                let p = self.load(at, 8);
                self.edge(p, ty, "a box");
                let size = (!self.is_resource(*x)).then(|| self.held(*x));
                work.items.push(Work::Free(
                    p,
                    charge::boxed(self.logical(*x)),
                    size,
                    "a box",
                ));
                work.items.push(Work::Value(p, *x));
            }
            FieldTy::FrozenBytes => {
                let capacity = self.load(at + 16, 8);
                if capacity != 0 {
                    let meta = self.load(at + 8, 8);
                    let block = if meta & 1 == 0 {
                        self.load(at, 8)
                    } else {
                        meta & !1
                    };
                    let size = (meta & 1 != 0).then_some(0);
                    self.free_as(block, charge::seq(capacity, 1), size, "frozen bytes");
                }
            }
            FieldTy::Seq(element) | FieldTy::Columns(element) => {
                self.push_rows(work, at, ty, element)?
            }
            // SEM-5, SEM-9: live entries in insertion order, each key before its value
            // (`map_entry`). Storage exists exactly when the capacity is not 0.
            FieldTy::Map(k, v) => {
                let block = self.load(at, 8);
                let slots = self.load(at + 8, 8);
                let capacity = self.load(at + 16, 8);
                work.room(1 + usize::from(capacity != 0))?;
                let e = map_entry(&self.m.types, &self.recipes, k, v);
                if capacity != 0 {
                    self.edge(block, ty, "map storage");
                    let key = field_size(&self.m.types, &self.recipes, k).2;
                    let value = field_size(&self.m.types, &self.recipes, v).2;
                    work.items.push(Work::Free(
                        block,
                        charge::map(capacity, key, value),
                        None,
                        "map storage",
                    ));
                }
                work.items.push(Work::Entries {
                    block,
                    slots,
                    i: 0,
                    e,
                    k: (**k).clone(),
                    v: (**v).clone(),
                });
            }
            // The environment names its captures' row; they are cleaned as that row
            // from offset 8, then the block is freed (crate docs, "Callable
            // environments").
            FieldTy::OwnFn(_) => {
                let environment = self.load(at + 8, 8);
                if environment == 0 {
                    return Ok(false);
                }
                work.room(2)?;
                self.edge(environment, ty, "an environment");
                let row = TypeRef(
                    u32::try_from(self.load(environment, 8) - ENV_BASE).expect("an environment"),
                );
                let size = 8 + self.fixed(row).size.next_multiple_of(8);
                let charge = charge::closure_env(self.logical(row));
                work.items.push(Work::Free(
                    environment,
                    charge,
                    Some(size),
                    "an environment",
                ));
                work.items.push(Work::Value(environment + 8, row));
            }
            FieldTy::Rc(x) | FieldTy::Arc(x) => {
                let node = self.load(at, 8);
                work.room(1)?;
                work.items.push(Work::Release(node, *x, false));
            }
            FieldTy::Shared(x) => {
                let node = self.load(at, 8);
                work.room(1)?;
                work.items.push(Work::Release(node, *x, true));
            }
            FieldTy::Handle(Handle::Causes) => {
                let head = self.load(at, 8);
                let cells = self.causes.remove(&head).expect("Causes dropped twice");
                let mut cell = head;
                while cell != 0 {
                    let next = self.load(cell + CELL_NEXT, 8);
                    let capacity = self.load(cell + CAUSE_CAPACITY, 8);
                    if capacity != 0 && capacity < CAUSE_KIND_START {
                        let data = self.load(cell, 8);
                        self.free(data);
                    }
                    self.free(cell);
                    cell = next;
                }
                for (l, n) in cells {
                    self.refund(l, n);
                }
            }
            FieldTy::Handle(h) => return H::drop_handle(self, t, at, *h),
            FieldTy::Code(_) => return H::drop_code(self, t, at),
            other => panic!("cleanup of {other:?} is not modelled"),
        }
        Ok(false)
    }

    /// SEM-4, MEM-24: the rows of a List or Columns carrier at `at`. A Columns block
    /// holds column k at the sum of the columns before it, each `capacity × stride`
    /// rounded up to 8; a List is its one column. Rows are cleaned in order, each
    /// row's columns in field order, and the block is refunded as List storage of
    /// the row.
    fn push_rows(&self, work: &mut Pending<'_>, at: u64, ty: &FieldTy, row: &FieldTy) -> X<()> {
        let block = self.load(at, 8);
        let length = self.load(at + 8, 8);
        let capacity = self.load(at + 16, 8);
        let list = matches!(ty, FieldTy::Seq(_));
        let what = if list {
            "list storage"
        } else {
            "columns storage"
        };
        if self.stride(row) == 0 {
            // SEM-4: no element storage, nothing to clean (capacity 2^64 - 1).
            return Ok(());
        }
        if capacity != 0 {
            self.edge(block, ty, what);
        }
        let walk = length != 0
            && (!hirsel_core_layout::terminal(&self.m.types, &self.recipes, ty)
                || !self.mem[split(block).0].marks.is_empty());
        work.room(usize::from(capacity != 0) + usize::from(walk))?;
        let strides = match list {
            true => vec![(row.clone(), self.stride(row))],
            false => hirsel_core_layout::column_strides(&self.m.types, &self.recipes, row),
        };
        let mut columns = Vec::new();
        let mut base = block;
        for (column, stride) in strides {
            columns.push((column, base, stride));
            base += (capacity * stride).next_multiple_of(8);
        }
        // Capacity 0 has no storage: empty, or static data the carrier does not own
        // (core.md "Literals").
        if capacity != 0 {
            let element = field_size(&self.m.types, &self.recipes, row).2;
            let size = (!list).then_some(base - block);
            work.items.push(Work::Free(
                block,
                charge::seq(capacity, element),
                size,
                what,
            ));
        }
        // Terminal rows only need a walk when a slot kernel has left marks to check.
        if walk {
            work.items.push(Work::Rows(columns, 0, length));
        }
        Ok(())
    }
}
