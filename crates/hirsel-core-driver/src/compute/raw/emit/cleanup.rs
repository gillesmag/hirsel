// Constant-stack worklist cleanup. A user finalizer suspends and resumes
// through the ordinary dispatcher, even when cleanup is already unwinding,
// and arbitrarily deep Box/Seq/Map/Inline structures drop without stack growth.
use super::*;
use hirsel_core_layout::{Encoding, Handle, TypeRef};
use std::collections::BTreeSet;

const DROP_VALUE: u32 = 0;
const DROP_FIELDS: u32 = 1;
const DROP_FREE_RESOURCE: u32 = 2;
const DROP_FINALIZER_END: u32 = 3;
const DROP_FREE_SEQ: u32 = 4;
const DROP_SEQ_START: u32 = 5;
const DROP_MAP_START: u32 = 6;
const DROP_RANGE: u32 = 7;
const DROP_MAP_RANGE: u32 = 8;
const DROP_BOX: u32 = 9;
const DROP_COUNTED: u32 = 10;
const DROP_CAUSES: u32 = 11;
const DROP_FROZEN_BYTES: u32 = 12;
const DROP_FREE_BOX: u32 = 13;
const DROP_OWN_FN: u32 = 14;
const DROP_RELEASE_NODE: u32 = 15;
const DROP_COLUMNS_START: u32 = 16;
const DROP_COLUMNS_ROW: u32 = 17;
const DROP_PACKET_OWNER: u32 = 18;
const DROP_PACKET_GRANT: u32 = 19;

pub(super) fn needs_drop(module: &Module, recipes: &[RecipeRow], ty: TypeId) -> bool {
    module.types[ty.index()].repr == Repr::Resource || recipes[ty.index()].drop.is_some()
}

struct Plan {
    types: BTreeSet<TypeRef>,
    box_types: BTreeSet<TypeRef>,
    counted_types: BTreeSet<TypeRef>,
    env_types: BTreeSet<TypeRef>,
    seq_elems: Vec<FieldTy>,
    columns_rows: Vec<FieldTy>,
    map_entries: Vec<(FieldTy, FieldTy)>,
}

impl Plan {
    fn new() -> Self {
        Self {
            types: BTreeSet::new(),
            box_types: BTreeSet::new(),
            counted_types: BTreeSet::new(),
            env_types: BTreeSet::new(),
            seq_elems: Vec::new(),
            columns_rows: Vec::new(),
            map_entries: Vec::new(),
        }
    }

    fn intern_seq_elem(&mut self, elem: &FieldTy) -> usize {
        if let Some(i) = self.seq_elems.iter().position(|e| e == elem) {
            return i;
        }
        let i = self.seq_elems.len();
        self.seq_elems.push(elem.clone());
        i
    }

    fn intern_columns_row(&mut self, row: &FieldTy) -> usize {
        if let Some(i) = self.columns_rows.iter().position(|e| e == row) {
            return i;
        }
        let i = self.columns_rows.len();
        self.columns_rows.push(row.clone());
        i
    }

    fn intern_map(&mut self, k: &FieldTy, v: &FieldTy) -> usize {
        if let Some(i) = self
            .map_entries
            .iter()
            .position(|(ek, ev)| ek == k && ev == v)
        {
            return i;
        }
        let i = self.map_entries.len();
        self.map_entries.push((k.clone(), v.clone()));
        i
    }

    fn visit_type(&mut self, module: &Module, recipes: &[RecipeRow], t: TypeRef) -> Result<()> {
        if !needs_drop(module, recipes, TypeId(t.0)) || !self.types.insert(t) {
            return Ok(());
        }
        if let Some(drop) = &recipes[t.index()].drop {
            if !matches!(recipes[t.index()].layout, Layout::Fixed(_)) {
                return Err(io::Error::other("compact drop recipe"));
            }
            for case_fields in &drop.fields {
                for field in case_fields {
                    self.visit_field(module, recipes, &field.ty)?;
                }
            }
        }
        Ok(())
    }

    fn visit_field(
        &mut self,
        module: &Module,
        recipes: &[RecipeRow],
        field: &FieldTy,
    ) -> Result<()> {
        match field {
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Fn
            | FieldTy::RegionRef(_)
            | FieldTy::Locator(_)
            | FieldTy::Borrow
            | FieldTy::View(_)
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_)
            | FieldTy::Link(_)
            | FieldTy::Text
            | FieldTy::Handle(Handle::Capability)
            | FieldTy::Handle(Handle::Causes | Handle::Media | Handle::Secret)
            | FieldTy::FrozenBytes
            | FieldTy::OwnFn => Ok(()),
            FieldTy::Inline(t) => self.visit_type(module, recipes, *t),
            FieldTy::Box(t) => {
                self.box_types.insert(*t);
                self.visit_type(module, recipes, *t)
            }
            FieldTy::Rc(t) | FieldTy::Arc(t) => {
                self.counted_types.insert(*t);
                self.visit_type(module, recipes, *t)
            }
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                if hirsel_core_layout::terminal(&module.types, recipes, field) =>
            {
                Ok(())
            }
            FieldTy::Seq(elem) | FieldTy::Array(elem, _) => {
                self.intern_seq_elem(elem);
                self.visit_field(module, recipes, elem)
            }
            FieldTy::Columns(row) => {
                self.intern_columns_row(row);
                for col in hirsel_core_layout::columns(&module.types, row) {
                    self.visit_field(module, recipes, col)?;
                }
                Ok(())
            }
            FieldTy::Map(k, v) => {
                self.intern_map(k, v);
                self.visit_field(module, recipes, k)?;
                self.visit_field(module, recipes, v)
            }
            _ => Err(io::Error::other(format!(
                "unavailable compute drop field {field:?}"
            ))),
        }
    }

    fn emit_push_field(
        &self,
        module: &Module,
        recipes: &[RecipeRow],
        field: &FieldTy,
        addr_expr: &str,
        out: &mut String,
    ) -> Result<()> {
        match field {
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Fn
            | FieldTy::RegionRef(_)
            | FieldTy::Locator(_)
            | FieldTy::Borrow
            | FieldTy::View(_)
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_)
            | FieldTy::Link(_)
            | FieldTy::Text
            | FieldTy::Handle(Handle::Capability) => {}
            FieldTy::Handle(Handle::Media | Handle::Secret) => {
                let kind = if matches!(field, FieldTy::Handle(Handle::Media)) {
                    DROP_PACKET_OWNER
                } else {
                    DROP_PACKET_GRANT
                };
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{kind}u, 0u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::Handle(Handle::Causes) => {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_CAUSES}u, 0u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::FrozenBytes => {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_FROZEN_BYTES}u, 0u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::OwnFn => {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_OWN_FN}u, 0u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::Inline(t) => {
                if self.types.contains(t) {
                    writeln!(
                        out,
                        "drop_push(d, (DropItem){{{DROP_VALUE}u, {}u, (addr)({addr_expr}), 0, 0}});",
                        t.0
                    )
                    .unwrap();
                }
            }
            FieldTy::Box(t) => {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_BOX}u, {}u, (addr)({addr_expr}), 0, 0}});",
                    t.0
                )
                .unwrap();
            }
            FieldTy::Rc(t) | FieldTy::Arc(t) => {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_COUNTED}u, {}u, (addr)({addr_expr}), 0, 0}});",
                    t.0
                )
                .unwrap();
            }
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                if hirsel_core_layout::terminal(&module.types, recipes, field) =>
            {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_FREE_SEQ}u, 0u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::Seq(elem) => {
                let id = self
                    .seq_elems
                    .iter()
                    .position(|e| e == elem.as_ref())
                    .unwrap();
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_SEQ_START}u, {id}u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::Columns(row) => {
                let id = self
                    .columns_rows
                    .iter()
                    .position(|e| e == row.as_ref())
                    .unwrap();
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_COLUMNS_START}u, {id}u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            FieldTy::Array(elem, count) => {
                if *count > 0 {
                    let id = self
                        .seq_elems
                        .iter()
                        .position(|e| e == elem.as_ref())
                        .unwrap();
                    writeln!(
                        out,
                        "drop_push(d, (DropItem){{{DROP_RANGE}u, {id}u, (addr)({addr_expr}), 0, {count}ull}});"
                    )
                    .unwrap();
                }
            }
            FieldTy::Map(k, v) => {
                let id = self
                    .map_entries
                    .iter()
                    .position(|(ek, ev)| ek == k.as_ref() && ev == v.as_ref())
                    .unwrap();
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_MAP_START}u, {id}u, (addr)({addr_expr}), 0, 0}});"
                )
                .unwrap();
            }
            _ => {
                return Err(io::Error::other(format!(
                    "unavailable compute drop field {field:?}"
                )));
            }
        }
        Ok(())
    }
}

fn reachable_functions(module: &Module, exports: &[Identity]) -> BTreeSet<FuncId> {
    let mut visited = BTreeSet::new();
    let mut pending = Vec::new();
    for (i, fun) in module.functions.iter().enumerate() {
        if fun.body.is_some()
            && (exports.is_empty() || exports.contains(&module.identity(fun.instance)))
        {
            pending.push(FuncId(i as u32));
        }
    }
    while let Some(func) = pending.pop() {
        if !visited.insert(func) {
            continue;
        }
        let Some(body) = &module.functions[func.index()].body else {
            continue;
        };
        for call in &body.calls {
            if let Callee::Direct(target) = call.callee {
                pending.push(target);
            }
        }
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    pending.push(function);
                }
                Inst::Drop { ty, .. } | Inst::Release { ty, .. } => {
                    let row = &module.types[ty.index()];
                    for hook in [row.finalizer, row.clone].into_iter().flatten() {
                        pending.push(FuncId(hook.0));
                    }
                }
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => {
                    let row = &module.types[ty.index()];
                    for hook in [row.finalizer, row.clone].into_iter().flatten() {
                        pending.push(FuncId(hook.0));
                    }
                }
                _ => {}
            }
        }
    }
    visited
}

pub(super) fn emit_worklist(
    module: &Module,
    recipes: &[RecipeRow],
    failures: &failure::Failures,
    exports: &[Identity],
    out: &mut String,
) -> Result<bool> {
    let reachable = reachable_functions(module, exports);
    let mut plan = Plan::new();
    for func in &reachable {
        let Some(body) = &module.functions[func.index()].body else {
            continue;
        };
        for inst in &body.insts {
            match *inst {
                Inst::Drop { ty, .. } => {
                    plan.visit_type(module, recipes, TypeRef(ty.0))?;
                }
                Inst::Release { ty, .. } => {
                    plan.counted_types.insert(TypeRef(ty.0));
                    plan.visit_type(module, recipes, TypeRef(ty.0))?;
                }
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => {
                    plan.env_types.insert(ty);
                    plan.visit_type(module, recipes, ty)?;
                }
                _ => {}
            }
        }
    }
    // Include finalizer hooks reachable via nested fields of visited drop types.
    let mut extra = Vec::new();
    for &t in &plan.types {
        if let Some(hook) = module.types[t.index()].finalizer {
            let f = FuncId(hook.0);
            if !reachable.contains(&f) {
                extra.push(f);
            }
        }
    }
    for func in extra {
        if let Some(body) = &module.functions[func.index()].body {
            for inst in &body.insts {
                match *inst {
                    Inst::Drop { ty, .. } => plan.visit_type(module, recipes, TypeRef(ty.0))?,
                    Inst::Release { ty, .. } => {
                        plan.counted_types.insert(TypeRef(ty.0));
                        plan.visit_type(module, recipes, TypeRef(ty.0))?;
                    }
                    Inst::Alloc {
                        kind: AllocKind::Environment { ty },
                        ..
                    } => {
                        plan.env_types.insert(ty);
                        plan.visit_type(module, recipes, ty)?;
                    }
                    _ => {}
                }
            }
        }
    }
    if plan.types.is_empty() && plan.counted_types.is_empty() {
        return Ok(false);
    }

    let track_status = !plan.counted_types.is_empty()
        || !plan.env_types.is_empty()
        || plan
            .types
            .iter()
            .any(|t| !failures.drop_is_mechanical(TypeId(t.0)));
    // Keep the activation footprint: a proof about returned status does not
    // change the guest's stack allowance or physical memory reserve.
    let status_field = if track_status { "failed" } else { "reserved" };

    let zero_status = if track_status { "d->failed = 0; " } else { "" };
    let merge_status = if track_status {
        "if (frame->pc == 1) { d->failed |= invocation.failed; invocation.failed = 0; frame->pc = 0; }"
    } else {
        ""
    };
    write!(
        out,
        "typedef struct {{ unsigned kind, aux; addr at; word index, limit; }} DropItem;\n\
         typedef struct {{\n\
             Frame header;\n\
             unsigned {status_field};\n\
             DropItem inline_items[16];\n\
             DropItem *items;\n\
             size_t len, cap;\n\
         }} DropFrame;\n\
         static void drop_push(DropFrame *d, DropItem item) {{\n\
             if (stopped()) return;\n\
             if (d->len == d->cap) {{\n\
                 size_t next_cap = d->cap * 2;\n\
                 DropItem *next = physical_alloc((word)next_cap * sizeof(DropItem), _Alignof(DropItem), 0);\n\
                 if (!next) return;\n\
                 DropItem *src = d->items ? d->items : d->inline_items;\n\
                 __builtin_memcpy(next, src, d->len * sizeof(DropItem));\n\
                 if (d->items) physical_free(owner((addr)(uintptr_t)d->items));\n\
                 d->items = next;\n\
                 d->cap = next_cap;\n\
             }}\n\
             (d->items ? d->items : d->inline_items)[d->len++] = item;\n\
         }}\n\
         static void drop_step(Frame *frame);\n\
         static void enter_drop(addr at, unsigned ty, word site) {{\n\
             DropFrame *d = (DropFrame *)push(drop_step, FRAME_STRIDE(sizeof(DropFrame)), site);\n\
             if (!d) return;\n\
             {zero_status}d->items = 0; d->len = 0; d->cap = 16;\n\
             drop_push(d, (DropItem){{0u, ty, at, 0, 0}});\n\
         }}\n\
         static void enter_release(addr node, unsigned ty, word site) {{\n\
             DropFrame *d = (DropFrame *)push(drop_step, FRAME_STRIDE(sizeof(DropFrame)), site);\n\
             if (!d) return;\n\
             {zero_status}d->items = 0; d->len = 0; d->cap = 16;\n\
             drop_push(d, (DropItem){{15u, ty, node, 0, 0}});\n\
         }}\n\
         static void drop_step(Frame *frame) {{\n\
             DropFrame *d = (DropFrame *)frame;\n\
             {merge_status}\n\
             while (d->len > 0 && !stopped()) {{\n\
                 DropItem item = (d->items ? d->items : d->inline_items)[--d->len];\n\
                 switch (item.kind) {{\n",
    )
    .unwrap();

    // DROP_VALUE
    writeln!(out, "case {DROP_VALUE}u: switch (item.aux) {{").unwrap();
    for &t in &plan.types {
        let row = &module.types[t.index()];
        let resource = row.repr == Repr::Resource;
        writeln!(out, "case {}u: {{", t.0).unwrap();
        if resource {
            writeln!(
                out,
                "addr blk = (addr)load(item.at, 4); if (stopped()) return;"
            )
            .unwrap();
            writeln!(
                out,
                "drop_push(d, (DropItem){{{DROP_FREE_RESOURCE}u, 0u, blk, 0, 0}});"
            )
            .unwrap();
            if recipes[t.index()].drop.is_some() {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_FIELDS}u, {}u, blk, 0, 0}});",
                    t.0
                )
                .unwrap();
            }
            if let Some(hook) = row.finalizer {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_FINALIZER_END}u, 0u, blk, 0, 0}});\n\
                     if (stopped()) return;\n\
                     finalizer_begin(blk); exchange[0] = blk; frame->pc = 1; enter{}(0); return;",
                    hook.0
                )
                .unwrap();
            }
        } else {
            if recipes[t.index()].drop.is_some() {
                writeln!(
                    out,
                    "drop_push(d, (DropItem){{{DROP_FIELDS}u, {}u, item.at, 0, 0}});",
                    t.0
                )
                .unwrap();
            }
            if let Some(hook) = row.finalizer {
                writeln!(
                    out,
                    "if (stopped()) return;\n\
                     exchange[0] = item.at; frame->pc = 1; enter{}(0); return;",
                    hook.0
                )
                .unwrap();
            }
        }
        writeln!(out, "}} break;").unwrap();
    }
    writeln!(out, "default: break; }} break;").unwrap();

    // DROP_FIELDS
    writeln!(out, "case {DROP_FIELDS}u: switch (item.aux) {{").unwrap();
    for &t in &plan.types {
        let Some(drop) = &recipes[t.index()].drop else {
            continue;
        };
        let Layout::Fixed(layout) = &recipes[t.index()].layout else {
            return Err(io::Error::other("compact drop recipe"));
        };
        writeln!(out, "case {}u: {{", t.0).unwrap();
        if drop.fields.len() > 1 {
            let tag = layout.tag.unwrap();
            writeln!(
                out,
                "word tag = load((item.at) + {}, {}); if (stopped()) return;",
                tag.offset, tag.width
            )
            .unwrap();
            if let Encoding::Niche {
                dataful,
                first,
                last,
                start,
            } = tag.encoding
            {
                writeln!(
                    out,
                    "word relative = (uint{}_t)(tag - {start}ull); tag = relative <= {}u ? relative + {first}u : {dataful}u;",
                    tag.width * 8,
                    last - first
                )
                .unwrap();
            }
            writeln!(out, "switch (tag) {{").unwrap();
        }
        for (case, fields) in drop.fields.iter().enumerate() {
            if drop.fields.len() > 1 {
                writeln!(out, "case {case}: ;").unwrap();
            }
            for field in fields.iter().rev() {
                plan.emit_push_field(
                    module,
                    recipes,
                    &field.ty,
                    &format!("item.at + {}", field.offset),
                    out,
                )?;
            }
            if drop.fields.len() > 1 {
                writeln!(out, "break;").unwrap();
            }
        }
        if drop.fields.len() > 1 {
            writeln!(out, "}}").unwrap();
        }
        writeln!(out, "}} break;").unwrap();
    }
    writeln!(out, "default: break; }} break;").unwrap();

    // DROP_FREE_RESOURCE / DROP_FINALIZER_END / DROP_FREE_SEQ / DROP_FREE_BOX / DROP_CAUSES / DROP_FROZEN_BYTES
    writeln!(
        out,
        "case {DROP_FREE_RESOURCE}u: free_value(item.at, 0); break;\n\
         case {DROP_FINALIZER_END}u: finalizer_end(item.at); break;\n\
         case {DROP_FREE_SEQ}u: drop_sequence(item.at); break;\n\
         case {DROP_FREE_BOX}u: free_owned(item.at, owned_charge(item.at)); break;\n\
         case {DROP_CAUSES}u: drop_chain((Cell *)(uintptr_t)load(item.at, 4)); break;\n\
         #if HAS_PACKET_OPS\n\
         case {DROP_PACKET_OWNER}u: {{ word key = load(item.at, 8); if (!stopped() && key) drop_packet_owner(key); }} break;\n\
         case {DROP_PACKET_GRANT}u: {{ word key = load(item.at, 8); if (!stopped() && key) drop_packet_grant(key); }} break;\n\
         #endif\n\
         case {DROP_FROZEN_BYTES}u: {{\n\
             if (load(item.at + 16, 8)) {{\n\
                 word meta = load(item.at + 8, 8);\n\
                 addr blk = (meta & 1) ? (addr)(meta & ~1ull) : (addr)load(item.at, 4);\n\
                 if (blk) free_owned(blk, owned_charge(blk));\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_BOX
    writeln!(
        out,
        "case {DROP_BOX}u: {{\n\
             addr bp = (addr)load(item.at, 4);\n\
             if (!stopped() && bp) {{\n\
                 switch (item.aux) {{"
    )
    .unwrap();
    for &t in &plan.box_types {
        if plan.types.contains(&t) {
            writeln!(
                out,
                "case {}u: drop_push(d, (DropItem){{{DROP_FREE_BOX}u, 0u, bp, 0, 0}}); drop_push(d, (DropItem){{{DROP_VALUE}u, {}u, bp, 0, 0}}); break;",
                t.0, t.0
            )
            .unwrap();
        }
    }
    writeln!(
        out,
        "default: free_owned(bp, owned_charge(bp)); break;\n\
                 }}\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_COUNTED (Rc / Arc field) & DROP_RELEASE_NODE (direct counted node pointer)
    writeln!(
        out,
        "case {DROP_COUNTED}u: {{\n\
             addr node = (addr)load(item.at, 4);\n\
             if (!stopped() && node) drop_push(d, (DropItem){{{DROP_RELEASE_NODE}u, item.aux, node, 0, 0}});\n\
         }} break;\n\
         case {DROP_RELEASE_NODE}u: {{\n\
             addr node = item.at;\n\
             if (!stopped() && node) {{\n\
                 word cnt = load(node, 8);\n\
                 if (!stopped()) {{\n\
                     cnt -= 1;\n\
                     store(node, cnt, 8);\n\
                     if (cnt == 0) {{\n\
                         switch (item.aux) {{"
    )
    .unwrap();
    for &t in &plan.counted_types {
        if plan.types.contains(&t) {
            writeln!(
                out,
                "case {}u: drop_push(d, (DropItem){{{DROP_FREE_BOX}u, 0u, node, 0, 0}}); drop_push(d, (DropItem){{{DROP_VALUE}u, {}u, (addr)(node + 8), 0, 0}}); break;",
                t.0, t.0
            )
            .unwrap();
        }
    }
    writeln!(
        out,
        "default: free_owned(node, owned_charge(node)); break;\n\
                         }}\n\
                     }}\n\
                 }}\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_OWN_FN (own fn closure carrier: code @0, env @pointer_bytes)
    let env_offset = PHYSICAL.pointer_bytes();
    writeln!(
        out,
        "case {DROP_OWN_FN}u: {{\n\
             addr env = (addr)load(item.at + {env_offset}, 4);\n\
             if (!stopped() && env) {{\n\
                 word ty = load(env, 8);\n\
                 if (!stopped()) {{\n\
                     switch (ty) {{"
    )
    .unwrap();
    for &t in &plan.env_types {
        if plan.types.contains(&t) {
            writeln!(
                out,
                "case {}ull: drop_push(d, (DropItem){{{DROP_FREE_BOX}u, 0u, env, 0, 0}}); drop_push(d, (DropItem){{{DROP_VALUE}u, {}u, (addr)(env + 8), 0, 0}}); break;",
                t.0, t.0
            )
            .unwrap();
        }
    }
    writeln!(
        out,
        "default: free_owned(env, owned_charge(env)); break;\n\
                     }}\n\
                 }}\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_SEQ_START
    writeln!(
        out,
        "case {DROP_SEQ_START}u: {{\n\
             if (load(item.at + 16, 8)) {{\n\
                 addr data = (addr)load(item.at, 4);\n\
                 word len = load(item.at + 8, 8);\n\
                 drop_push(d, (DropItem){{{DROP_FREE_SEQ}u, 0u, item.at, 0, 0}});\n\
                 if (len) drop_push(d, (DropItem){{{DROP_RANGE}u, item.aux, data, 0, len}});\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_MAP_START
    writeln!(
        out,
        "case {DROP_MAP_START}u: {{\n\
             if (load(item.at + 16, 8)) {{\n\
                 addr data = (addr)load(item.at, 4);\n\
                 word slots = load(item.at + 8, 8);\n\
                 drop_push(d, (DropItem){{{DROP_FREE_SEQ}u, 0u, item.at, 0, 0}});\n\
                 if (slots) drop_push(d, (DropItem){{{DROP_MAP_RANGE}u, item.aux, data, 0, slots}});\n\
             }}\n\
         }} break;"
    )
    .unwrap();

    // DROP_RANGE
    writeln!(
        out,
        "case {DROP_RANGE}u: {{\n\
             if (item.index < item.limit) {{\n\
                 drop_push(d, (DropItem){{{DROP_RANGE}u, item.aux, item.at, item.index + 1, item.limit}});\n\
                 switch (item.aux) {{"
    )
    .unwrap();
    for (id, elem) in plan.seq_elems.iter().enumerate() {
        let stride = PHYSICAL
            .held_size(&module.types, recipes, Repr::Own, elem)
            .0;
        writeln!(out, "case {id}u: {{").unwrap();
        plan.emit_push_field(
            module,
            recipes,
            elem,
            &format!("item.at + item.index * {stride}ull"),
            out,
        )?;
        writeln!(out, "}} break;").unwrap();
    }
    writeln!(
        out,
        "default: break; }}\n             }}\n         }} break;"
    )
    .unwrap();

    // DROP_MAP_RANGE
    writeln!(out, "case {DROP_MAP_RANGE}u: switch (item.aux) {{").unwrap();
    for (id, (k, v)) in plan.map_entries.iter().enumerate() {
        let layout = PHYSICAL.map_entry(&module.types, recipes, k, v);
        writeln!(
            out,
            "case {id}u: {{\n\
                 while (item.index < item.limit && !load(item.at + item.index * {}ull + {}, 8)) item.index++;\n\
                 if (item.index < item.limit) {{\n\
                     addr entry = (addr)(item.at + item.index * {}ull);\n\
                     drop_push(d, (DropItem){{{DROP_MAP_RANGE}u, item.aux, item.at, item.index + 1, item.limit}});\n",
            layout.stride, layout.meta, layout.stride
        )
        .unwrap();
        // Push value first, key second so key drops before value (SEM-9).
        plan.emit_push_field(
            module,
            recipes,
            v,
            &format!("entry + {}", layout.value),
            out,
        )?;
        plan.emit_push_field(module, recipes, k, &format!("entry + {}", layout.key), out)?;
        writeln!(out, "}} }} break;").unwrap();
    }
    writeln!(out, "default: break; }} break;").unwrap();

    // DROP_COLUMNS_START / DROP_COLUMNS_ROW
    writeln!(
        out,
        "case {DROP_COLUMNS_START}u: {{\n\
             if (load(item.at + 16, 8)) {{\n\
                 word len = load(item.at + 8, 8);\n\
                 drop_push(d, (DropItem){{{DROP_FREE_SEQ}u, 0u, item.at, 0, 0}});\n\
                 if (len) drop_push(d, (DropItem){{{DROP_COLUMNS_ROW}u, item.aux, item.at, 0, len}});\n\
             }}\n\
         }} break;\n\
         case {DROP_COLUMNS_ROW}u: {{\n\
             if (item.index < item.limit) {{\n\
                 addr data = (addr)load(item.at, 4);\n\
                 word cap = load(item.at + 16, 8);\n\
                 if (!stopped()) {{\n\
                     drop_push(d, (DropItem){{{DROP_COLUMNS_ROW}u, item.aux, item.at, item.index + 1, item.limit}});\n\
                     switch (item.aux) {{"
    )
    .unwrap();
    for (id, row) in plan.columns_rows.iter().enumerate() {
        let cols: Vec<(&FieldTy, u64)> = hirsel_core_layout::columns(&module.types, row)
            .into_iter()
            .map(|c| {
                (
                    c,
                    PHYSICAL.held_size(&module.types, recipes, Repr::Own, c).0,
                )
            })
            .collect();
        writeln!(out, "case {id}u: {{").unwrap();
        writeln!(out, "word base0 = (word)data;").unwrap();
        for (k, &(_, stride)) in cols.iter().enumerate() {
            if k + 1 < cols.len() {
                writeln!(
                    out,
                    "word base{} = base{k} + ((cap * {stride}ull + 7ull) & ~7ull);",
                    k + 1
                )
                .unwrap();
            }
        }
        // Push in reverse column order so column 0 drops first (SEM-9).
        for (k, &(col, stride)) in cols.iter().enumerate().rev() {
            plan.emit_push_field(
                module,
                recipes,
                col,
                &format!("base{k} + item.index * {stride}ull"),
                out,
            )?;
        }
        writeln!(out, "}} break;").unwrap();
    }
    writeln!(
        out,
        "default: break; }}\n\
                 }}\n\
             }}\n\
         }} break;\n\
                  default: __builtin_unreachable();\n\
                  }}\n\
              }}\n\
              if (d->items) physical_free(owner((addr)(uintptr_t)d->items));\n\
              if (stopped()) return;\n\
              invocation.failed = {};\n\
              pop(frame);\n\
          }}\n",
        if track_status { "d->failed" } else { "0" }
    )
    .unwrap();

    Ok(true)
}

impl Code<'_> {
    pub(super) fn drop_value(
        &mut self,
        i: usize,
        ty: TypeId,
        address: AddressId,
        fail: Option<BlockId>,
        site: &str,
    ) -> Result<()> {
        if !needs_drop(self.module, self.recipes, ty) {
            return Ok(());
        }
        writeln!(
            self.out,
            "frame->pc = {}; enter_drop({}, {}u, {site}); return;\nresume{i}: ;",
            i + 1,
            self.registers.address(address),
            ty.0,
        )
        .unwrap();
        if !self.failures.drop_is_mechanical(ty) {
            writeln!(self.out, "if (invocation.failed) {{ {} }}", failure(fail)).unwrap();
        }
        Ok(())
    }

    pub(super) fn release_counted(
        &mut self,
        i: usize,
        node: ValueId,
        ty: TypeId,
        site: &str,
    ) -> Result<()> {
        if !needs_drop(self.module, self.recipes, ty) {
            writeln!(
                self.out,
                "{{ addr n = (addr){}; if (n) {{ word c = load(n, 8); if (stopped()) return; c -= 1; store(n, c, 8); if (c == 0) free_owned(n, owned_charge(n)); }} }}",
                self.registers.value(node)
            )
            .unwrap();
            return Ok(());
        }
        writeln!(
            self.out,
            "frame->pc = {}; enter_release((addr){}, {}u, {site}); return;\nresume{i}: ;",
            i + 1,
            self.registers.value(node),
            ty.0
        )
        .unwrap();
        Ok(())
    }
}
