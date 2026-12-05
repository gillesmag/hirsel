//! Each function resumes at entry or just after a call. The dispatcher alone
//! enters a callee, so indirect and mutually recursive calls use guest storage.
use super::{Boundary, ComputeProfile, Revisions};
use hirsel_core_ir::*;
use hirsel_core_layout::{Layout, PhysicalLayout, RecipeRow, Repr};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt::Write, io};

mod address;
mod arithmetic;
mod boundary;
pub(super) use boundary::FUNCTIONS as ABI_FUNCTIONS;
mod cleanup;
mod instruction;
mod payer;
mod registers;
use registers::Registers;
mod runtime;
mod scalar;
mod static_code;
mod vector;
use hirsel_core_layout::FieldTy;

type Result<T> = io::Result<T>;
const PHYSICAL: PhysicalLayout = PhysicalLayout::Wasm32;
const FRAME_ALIGN: u64 = 16;
// In runtime.h, two 32-bit pointers, a 64-bit caller site and a 32-bit pc,
// padded to the header's eight-byte alignment.
const FRAME_HEADER_BYTES: u64 = 24;
// In heap.h, a 64-bit charge and a 32-bit active flag, padded to eight bytes.
const FRAME_CHARGE_BYTES: u64 = 16;
const FRAME_CHARGE_ALIGN: u64 = 8;

fn size(ty: Ty) -> Result<u64> {
    match ty {
        Ty::Ptr => Ok(PHYSICAL.pointer_bytes()),
        Ty::Scalar(s) => Ok(s.size()),
        Ty::Vector(shape) => Ok(shape.size()),
    }
}

fn place(module: &Module, recipes: &[RecipeRow], ty: PlaceTy) -> Result<(u64, u64)> {
    Ok(match ty {
        PlaceTy::Value(Ty::Vector(shape)) => (shape.size(), shape.lane().size()),
        PlaceTy::Value(t) => (size(t)?, size(t)?),
        PlaceTy::Declared(t) => match module.types[t.index()].repr {
            Repr::Region | Repr::Resource => (4, 4),
            _ => match &recipes[t.index()].layout {
                Layout::Fixed(f) => (f.size, f.align),
                Layout::Compact(_) => {
                    return Err(io::Error::other("compact blob requires a locator"));
                }
            },
        },
    })
}

struct FrameLayout {
    registers: Registers,
    charges: BTreeSet<AddressId>,
    homes: Vec<u64>,
    slot_bytes: u64,
    slot_align: u64,
    stride: u64,
}

impl FrameLayout {
    fn new(module: &Module, recipes: &[RecipeRow], body: &Body) -> Result<Self> {
        let registers = Registers::new(body);
        let charges = body.frame_obligations();
        let mut frame_end = registers.field_end(FRAME_HEADER_BYTES);
        if !charges.is_empty() {
            frame_end = frame_end.next_multiple_of(FRAME_CHARGE_ALIGN)
                + FRAME_CHARGE_BYTES * charges.len() as u64;
        }

        // Slots share space when no point needs both.
        let mut placing = Vec::with_capacity(body.slots.len());
        let mut slot_align = 1;
        for (i, &slot) in body.slots.iter().enumerate() {
            let (bytes, align) = place(module, recipes, slot)?;
            placing.push((i, bytes.max(1), align.max(1)));
            slot_align = slot_align.max(align);
        }
        let mut homes = vec![0; placing.len()];
        let mut slot_bytes = 0;
        for (slot, at, end) in extent::place_slots(body, &module.signatures, 0, &placing) {
            homes[slot] = at;
            slot_bytes = slot_bytes.max(end);
        }
        let stride =
            (frame_end.next_multiple_of(slot_align) + slot_bytes).next_multiple_of(FRAME_ALIGN);
        Ok(Self {
            registers,
            charges,
            homes,
            slot_bytes,
            slot_align,
            stride,
        })
    }
}

pub(in super::super) struct Frames {
    recipes: Vec<RecipeRow>,
    layouts: Vec<Option<FrameLayout>>,
}

impl Frames {
    pub(in super::super) fn new(module: &Module, profile: ComputeProfile) -> Result<Self> {
        let recipes = PHYSICAL
            .recipes(&module.types)
            .map_err(|e| io::Error::other(format!("wasm32 layout: {e:?}")))?;
        let mut layouts = Vec::with_capacity(module.functions.len());
        let mut minimum = 0;
        for function in &module.functions {
            let layout = if let Some(body) = &function.body {
                let layout = FrameLayout::new(module, &recipes, body)?;
                if body
                    .insts
                    .iter()
                    .any(|inst| matches!(inst, Inst::StackCheck { .. }))
                {
                    minimum = minimum.max(layout.stride);
                }
                Some(layout)
            } else {
                None
            };
            layouts.push(layout);
        }
        let stack = profile.stack_bytes;
        if u64::from(stack) < minimum {
            return Err(io::Error::other(format!(
                "compute.stack_bytes: {stack} bytes are below the minimum of {minimum} bytes for one activation frame"
            )));
        }
        Ok(Self { recipes, layouts })
    }
}

struct Code<'a> {
    module: &'a Module,
    recipes: &'a [RecipeRow],
    failures: &'a failure::Failures,
    function: FuncId,
    body: &'a Body,
    registers: &'a Registers,
    /// Each slot's offset in the frame's slot bytes.
    homes: &'a [u64],
    /// Matched `LimitExit` instruction indices whose scope cannot attach to the child payer.
    empty_byte_exits: BTreeSet<usize>,
    out: &'a mut String,
    sites: Option<&'a BTreeMap<(u32, u32), usize>>,
}

fn canonical_word(ty: Ty, bits: &str) -> Result<String> {
    let width = size(ty)? * 8;
    Ok(if ty.is_float() {
        format!("bits{width}(f{width}({bits}))")
    } else {
        format!("(uint{width}_t)({bits})")
    })
}

fn failure(block: Option<BlockId>) -> String {
    block.map_or_else(|| "goto propagate;".into(), |b| format!("goto b{};", b.0))
}
impl Code<'_> {
    fn site(&self, anchor: Option<Anchor>) -> String {
        if let Some(anchor) = anchor
            && !self.module.items[anchor.item.index()].package_is("core", "1")
        {
            if let Some(sites) = self.sites {
                return format!("{}u", sites[&(anchor.item.0, anchor.start)]);
            }
            return format!(
                "(((word)(addr)(uintptr_t)item{} << 32) | {}u)",
                anchor.item.0, anchor.start
            );
        }
        let function = &self.module.functions[self.function.index()];
        if hirsel_core_ir::source::inherits_site(&self.module.instances[function.instance.index()])
        {
            "frame->caller_site".into()
        } else {
            "0".into()
        }
    }

    fn register(&self, id: ValueId) -> String {
        self.registers.value(id)
    }
    fn exchange(&self, id: ValueId, k: usize) -> String {
        if matches!(self.body.values[id.index()], Ty::Vector(_)) {
            format!("vector_exchange[{k}]")
        } else {
            format!("exchange[{k}]")
        }
    }
    fn edge(&mut self, e: EdgeId) {
        let edge = &self.body.edges[e.index()];
        let args = edge.args.get(&self.body.pools.values).unwrap();
        let params = self.body.blocks[edge.target.index()]
            .params
            .get(&self.body.pools.values)
            .unwrap();
        writeln!(self.out, "{{").unwrap();
        for (i, arg) in args.iter().enumerate() {
            let ty = if matches!(self.body.values[arg.index()], Ty::Vector(_)) {
                "VectorBytes"
            } else {
                "word"
            };
            writeln!(self.out, "{ty} e{i} = {};", self.register(*arg)).unwrap();
        }
        for (i, param) in params.iter().enumerate() {
            writeln!(self.out, "{} = e{i};", self.register(*param)).unwrap();
        }
        writeln!(self.out, "goto b{}; }}", edge.target.0).unwrap();
    }
    fn body(&mut self, layout: &FrameLayout) -> Result<()> {
        let n = self.function.0;
        writeln!(self.out, "typedef struct {{ Frame header;").unwrap();
        self.registers.fields(self.out);
        for obligation in &layout.charges {
            writeln!(self.out, "FrameCharge charge{};", obligation.0).unwrap();
        }
        if layout.slot_bytes != 0 {
            writeln!(
                self.out,
                "_Alignas({}) unsigned char slots[{}];",
                layout.slot_align, layout.slot_bytes
            )
            .unwrap();
        }
        writeln!(self.out, "}} Frame{n};\nstatic void step{n}(Frame *);\nstatic void enter{n}(word site) {{\nFrame{n} *f = (Frame{n}*)push(step{n}, {}u, site);\nif (!f) return;", layout.stride).unwrap();
        for obligation in &layout.charges {
            writeln!(self.out, "f->charge{}.active = 0;", obligation.0).unwrap();
        }
        for (i, param) in self.body.blocks[0]
            .params
            .get(&self.body.pools.values)
            .unwrap()
            .iter()
            .enumerate()
        {
            let ty = self.body.values[param.index()];
            let word = self.exchange(*param, i);
            let word = if matches!(ty, Ty::Vector(_)) {
                word
            } else {
                canonical_word(ty, &word)?
            };
            writeln!(self.out, "{} = {word};", self.register(*param)).unwrap();
        }
        writeln!(
            self.out,
            "}}\nstatic void step{n}(Frame *frame) {{\nFrame{n} *f = (Frame{n}*)frame;"
        )
        .unwrap();
        self.registers.locals(self.out);
        writeln!(self.out, "switch (frame->pc) {{ case 0: goto b0;").unwrap();
        for (i, inst) in self.body.insts.iter().enumerate() {
            match inst {
                Inst::Call { call }
                    if !matches!(self.body.calls[call.index()].callee, Callee::Runtime(_)) =>
                {
                    writeln!(self.out, "case {}: goto resume{i};", i + 1).unwrap();
                }
                Inst::Drop { ty, .. } | Inst::Release { ty, .. }
                    if cleanup::needs_drop(self.module, self.recipes, *ty) =>
                {
                    writeln!(self.out, "case {}: goto resume{i};", i + 1).unwrap();
                }
                _ => {}
            }
        }
        writeln!(self.out, "default: __builtin_unreachable(); }}").unwrap();
        for (bi, block) in self.body.blocks.iter().enumerate() {
            writeln!(self.out, "b{bi}: ;").unwrap();
            for (j, inst) in block
                .insts
                .get(&self.body.insts)
                .unwrap()
                .iter()
                .enumerate()
            {
                let i = block.insts.start as usize + j;
                self.instruction(i, inst).map_err(|e| {
                    io::Error::other(format!(
                        "{} at {:?}: {e}",
                        self.module
                            .render_instance(self.module.functions[n as usize].instance),
                        self.body.inst_anchors[i]
                    ))
                })?;
            }
            match self.body.terminators[bi] {
                Terminator::Jump(e) => self.edge(e),
                Terminator::Branch { condition, yes, no } => {
                    writeln!(self.out, "if ({})", self.registers.value(condition)).unwrap();
                    self.edge(yes);
                    self.edge(no);
                }
                Terminator::Switch {
                    value,
                    arms,
                    otherwise,
                } => {
                    writeln!(self.out, "switch ({}) {{", self.registers.value(value)).unwrap();
                    for arm in arms.get(&self.body.pools.arms).unwrap() {
                        writeln!(self.out, "case {}ull:", arm.value).unwrap();
                        self.edge(arm.edge);
                    }
                    writeln!(self.out, "default:").unwrap();
                    self.edge(otherwise);
                    writeln!(self.out, "}}").unwrap();
                }
                Terminator::Return(values) => {
                    for (i, val) in values
                        .get(&self.body.pools.values)
                        .unwrap()
                        .iter()
                        .enumerate()
                    {
                        writeln!(
                            self.out,
                            "{} = {};",
                            self.exchange(*val, i),
                            self.register(*val)
                        )
                        .unwrap();
                    }
                    writeln!(self.out, "invocation.failed = 0; pop(frame); return;").unwrap();
                }
                Terminator::Raise { cause, cleanup } => {
                    let at = self.site(block.anchor);
                    match cause {
                        RaiseCause::Unwrap(address) => {
                            let value =
                                address.map_or_else(|| "0".into(), |a| self.registers.address(a));
                            let program = hirsel_core_ir::unwrap_program(
                                address,
                                self.body,
                                &self.module.types,
                                self.recipes,
                                PHYSICAL,
                            );
                            // Sized to the bytes, so the literal carries no NUL.
                            write!(
                                self.out,
                                "{{ static const unsigned char program[{}] = ",
                                program.len().max(1)
                            )
                            .unwrap();
                            literal(self.out, &program);
                            writeln!(self.out, "; record_unwrap({at}, {value}, program); }}")
                                .unwrap();
                        }
                        RaiseCause::Bounds => writeln!(self.out, "cause(1, {at});").unwrap(),
                        RaiseCause::Capacity {
                            requested,
                            available,
                        } => writeln!(
                            self.out,
                            "record({at}, {}, {}, CAUSE_KIND_START + 6, 0);",
                            self.registers.value(requested),
                            self.registers.value(available)
                        )
                        .unwrap(),
                        // A compute cause has no PROG-3 line, so a failed
                        // `assert` records its message alone.
                        RaiseCause::Fail(address) | RaiseCause::Assert { text: address, .. } => {
                            let msg = self.registers.address(address);
                            writeln!(
                                self.out,
                                "record({at}, load({msg},4), load({msg}+8,8), load({msg}+16,8), 0);"
                            )
                            .unwrap();
                        }
                    }
                    writeln!(self.out, "{}", failure(cleanup)).unwrap();
                }
                Terminator::Propagate => writeln!(self.out, "goto propagate;").unwrap(),
                Terminator::Unreachable => writeln!(self.out, "__builtin_unreachable();").unwrap(),
            }
        }
        writeln!(
            self.out,
            "propagate: invocation.failed = 1; pop(frame);\n}}"
        )
        .unwrap();
        Ok(())
    }
}

pub(in super::super) fn sites(module: &Module) -> BTreeMap<(u32, u32), usize> {
    module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .flat_map(|b| {
            b.inst_anchors
                .iter()
                .copied()
                .chain(b.blocks.iter().map(|b| b.anchor))
        })
        .flatten()
        .filter(|anchor| !module.items[anchor.item.index()].package_is("core", "1"))
        .map(|a| (a.item.0, a.start))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(i, key)| (key, i + 1))
        .collect()
}

pub(super) fn program(
    module: &Module,
    exports: &[Identity],
    profile: ComputeProfile,
    boundary: Boundary<'_>,
    revisions: &Revisions,
    frames: &Frames,
) -> Result<String> {
    let recipes = &frames.recipes;
    let failures = failure::Failures::with_recipes(
        module,
        recipes,
        crate::compute::operations::may_return_failure,
    );
    let mut out = format!(
        "#define STACK_BYTES {}u\n#define FRAME_ALIGN {FRAME_ALIGN}u\n",
        profile.stack_bytes
    );
    writeln!(
        out,
        "#define MEMORY_BYTES {}ull",
        u64::from(profile.memory_pages) * 65536
    )
    .unwrap();
    writeln!(out, "#define CLEANUP_BYTES {}u", profile.cleanup_bytes).unwrap();
    let has_map_ops = crate::compute::operations::contains_map_ops(module);
    let map_key = match boundary {
        Boundary::Words => has_map_ops,
        Boundary::Frame { map_key, .. } => map_key,
    };
    writeln!(
        out,
        "#define HAS_MAP_OPS {}\n#define USES_MAP_KEY {}\n#define MAP_MIX {:#x}ull",
        u8::from(has_map_ops),
        u8::from(map_key),
        hirsel_core_layout::map_index::MIX
    )
    .unwrap();
    let has_packet_ops = crate::compute::operations::contains_packet_ops(module);
    let packet_fixture = matches!(
        boundary,
        Boundary::Frame {
            packet_fixture: true,
            ..
        }
    );
    if has_packet_ops != packet_fixture {
        return Err(io::Error::other(
            "packet operations require the private Compute fixture",
        ));
    }
    writeln!(out, "#define HAS_PACKET_OPS {}", u8::from(has_packet_ops)).unwrap();
    out.push_str(include_str!("runtime.h"));
    out.push_str(include_str!("map.h"));
    writeln!(
        out,
        "#define FRAME_LIST_LINK_BYTES {}u",
        hirsel_core_layout::FRAME_LIST_LINK_BYTES
    )
    .unwrap();
    out.push_str(include_str!("heap.h"));
    writeln!(
        out,
        "#define CAUSE_KIND_START {}ull\n#define CAUSE_CHARGE {}u",
        hirsel_core_layout::abi_layout::CAUSE_KIND_START,
        hirsel_core_layout::charge::CAUSE_CELL
    )
    .unwrap();
    out.push_str("#define HIRSEL_ABORT_FREESTANDING\n");
    out.push_str(hirsel_core_layout::show::PORTABLE_RENDERER);
    writeln!(
        out,
        "_Static_assert(HIRSEL_ABORT_DEPTH == {}, \"the stack proof counts the abort renderer at this depth\");",
        super::ABORT_DEPTH
    )
    .unwrap();
    out.push_str(include_str!("causes.h"));
    out.push_str(include_str!("steps.h"));
    out.push_str(include_str!("resource.h"));
    out.push_str(include_str!("packet.h"));
    let sites = match boundary {
        Boundary::Words => None,
        Boundary::Frame { .. } => Some(sites(module)),
    };
    // A live cause refers directly to its item's NUL-terminated path. LTO
    // and section GC discard strings whose source sites cannot be observed.
    if sites.is_none() {
        for (i, item) in module.items.iter().enumerate() {
            let path = item.to_string();
            write!(out, "static const char item{i}[] = ").unwrap();
            literal(&mut out, path.as_bytes());
            writeln!(out, ";").unwrap();
        }
    }
    for (i, data) in module.statics.iter().enumerate() {
        if let Static::Computed { constant, .. } = data {
            return Err(io::Error::other(format!(
                "unbound compute constant {constant}"
            )));
        }
        let (align, bytes) = data.physical(PHYSICAL, &module.types, recipes);
        write!(
            out,
            "static _Alignas({align}) const unsigned char data{i}[] = "
        )
        .unwrap();
        // The literal's NUL is the byte past the data every static has held.
        literal(&mut out, &bytes);
        writeln!(out, ";").unwrap();
    }
    let max = module
        .signatures
        .iter()
        .map(|s| (s.params.len() + usize::from(s.dest.is_some())).max(s.results.len()))
        .max()
        .unwrap_or(0)
        .max(4);
    writeln!(
        out,
        "static VectorBytes vector_exchange[{max}];\nstatic word exchange[{max}];\nword raw_words[{}];",
        max.max(5)
    )
    .unwrap();
    for (i, fun) in module.functions.iter().enumerate() {
        if fun.body.is_some() {
            writeln!(out, "static void enter{i}(word);").unwrap();
        }
    }

    static_code::emit(module, revisions, &mut out)?;
    let has_drops = cleanup::emit_worklist(module, recipes, &failures, exports, &mut out)?;
    let transparent = payer::transparent_functions(module, recipes);
    for (i, (fun, layout)) in module.functions.iter().zip(&frames.layouts).enumerate() {
        if let Some(layout) = layout {
            let body = fun.body.as_ref().unwrap();
            Code {
                module,
                recipes,
                failures: &failures,
                function: FuncId(i as u32),
                body,
                registers: &layout.registers,
                homes: &layout.homes,
                empty_byte_exits: payer::empty_exits(module, recipes, &transparent, body),
                sites: sites.as_ref(),
                out: &mut out,
            }
            .body(layout)?;
        }
    }
    // Below the catchable allowance and its cleanup margin, keep enough
    // physical storage for a refused frame and every acyclic engine frame.
    writeln!(
        out,
        "static _Alignas(FRAME_ALIGN) unsigned char activations[STACK_BYTES + CLEANUP_BYTES"
    )
    .unwrap();
    if has_drops {
        writeln!(out, "+ FRAME_STRIDE(sizeof(DropFrame))").unwrap();
    }
    for layout in frames.layouts.iter().flatten() {
        writeln!(out, "+ {}u", layout.stride).unwrap();
    }
    writeln!(out, "];\nstatic unsigned char *activation_storage(void) {{ return activations; }}\nstatic size_t activation_capacity(void) {{ return sizeof(activations); }}").unwrap();
    let roots = exports
        .iter()
        .map(|root| {
            let (i, func) = module
                .functions
                .iter()
                .enumerate()
                .find(|(_, f)| module.identity(f.instance) == *root && f.body.is_some())
                .ok_or_else(|| {
                    io::Error::other(format!("missing compute export {}", root.definition))
                })?;
            Ok((i, &module.signatures[func.signature.index()]))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Boundary::Frame {
        input_bytes,
        roles,
        packet_fixture,
        ..
    } = boundary
    {
        boundary::emit(&mut out, &roots, roles, input_bytes, packet_fixture)?;
        return Ok(out);
    }
    writeln!(out,"unsigned raw_call(unsigned id, word bytes, word steps, word key_lo, word key_hi) {{
if (stopped()) return invocation.status;
invocation = (Invocation){{.stack_limit=STACK_BYTES}}; init_map_key(key_lo, key_hi); heap_reset(bytes); reset_steps(steps); reset_causes();
switch(id) {{").unwrap();
    for (id, (i, sig)) in roots.into_iter().enumerate() {
        let args = sig.params.len() + usize::from(sig.dest.is_some());
        writeln!(
            out,
            "case {id}: __builtin_memcpy(exchange,raw_words,{}); enter{i}(0); break;",
            args * 8
        )
        .unwrap();
    }
    writeln!(out,"default: return 3; }}\nwhile (invocation.top && !stopped()) invocation.top->resume(invocation.top);\nif (stopped()) return invocation.status;\nif (causes.head) {{ Cell *c = causes.head; raw_words[0]=cell_kind(c); raw_words[1]=c->value[3]; raw_words[2]=c->value[0]; raw_words[3]=c->value[1]; raw_words[4]=(uintptr_t)c; }} else __builtin_memcpy(raw_words,exchange,sizeof(exchange));\nreturn invocation.status; }}").unwrap();
    Ok(out)
}

#[cfg(test)]
mod tests;

/// Bytes as one C string literal: one token where a `{b,b,...}` list costs a
/// token and an initializer node per byte; the object bytes are the same.
/// Printable ASCII stays as it is except `"`, `\` and `?` (`??x` can read as a
/// trigraph); every other byte is a three-digit octal escape, which a following
/// digit cannot extend.
pub(super) fn literal(out: &mut String, bytes: &[u8]) {
    out.push('"');
    for &byte in bytes {
        match byte {
            b'"' | b'\\' | b'?' => write!(out, "\\{byte:03o}").unwrap(),
            b' '..=b'~' => out.push(byte as char),
            _ => write!(out, "\\{byte:03o}").unwrap(),
        }
    }
    out.push('"');
}
