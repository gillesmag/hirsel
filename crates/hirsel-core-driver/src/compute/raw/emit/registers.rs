//! A dispatcher return ends the lifetime of its C locals. Keep an SSA name in
//! the guest frame when it crosses a block or a possible suspension. LLVM can
//! then allocate straight-line temporaries as ordinary Wasm locals.
//!
//! Frame names share fields by liveness. A name is live from its definition
//! to its last use on any path, failure edges included, and two names of one
//! class (word, address, vector) take one field when neither is defined while
//! the other is live. An instruction's results never share with its operands:
//! a call or drop that suspends reads them again when it resumes.
//!
//! A value has one definition, which dominates its uses. Walking the blocks in
//! reverse postorder therefore meets a definition before every block the name
//! is live into, and the lowest free field at each definition is a valid
//! choice. A name this does not hold for keeps a field of its own: one defined
//! more than once (an address evaluated on each arm before a join), one live
//! into the entry block, and one that only unreachable blocks name.
use super::*;

const LOCAL: u32 = u32::MAX;

struct Class {
    ty: &'static str,
    field: &'static str,
    bytes: u64,
    align: u64,
}

// The Wasm32 C layout of the arrays declared in this order in each frame.
const CLASSES: [Class; 3] = [
    Class {
        ty: "addr",
        field: "p",
        bytes: 4,
        align: 4,
    },
    Class {
        ty: "VectorBytes",
        field: "x",
        bytes: 32,
        align: 8,
    },
    Class {
        ty: "word",
        field: "w",
        bytes: 8,
        align: 8,
    },
];

pub(super) struct Registers {
    /// Each name's class, and its field in the class's array or `LOCAL`.
    class: Vec<u8>,
    field: Vec<u32>,
    values: usize,
    /// Each class's field count.
    counts: [u32; 3],
}

fn class(body: &Body, name: usize) -> usize {
    match body.values.get(name) {
        None => 0,
        Some(Ty::Vector(_)) => 1,
        Some(_) => 2,
    }
}

/// Whether each name is touched in more than one region: a block, or a stretch
/// of one between suspensions.
fn saved(body: &Body) -> Vec<bool> {
    let mut regions = vec![None; body.values.len() + body.addresses.len()];
    let mut saved = vec![false; regions.len()];
    let mut region = 0usize;
    for (bi, block) in body.blocks.iter().enumerate() {
        region += 1;
        // Incoming block arguments are written on predecessor edges or by enter().
        for p in block.params.get(&body.pools.values).unwrap() {
            saved[p.index()] = true;
        }
        let mut touch = |name: usize, here| {
            if regions[name]
                .replace(here)
                .is_some_and(|prior| prior != here)
            {
                saved[name] = true;
            }
        };
        for inst in block.insts.get(&body.insts).unwrap() {
            let (uses, defs) = extent::operands(body, inst);
            for &u in &uses {
                touch(u, region);
            }
            if matches!(inst, Inst::Drop { .. } | Inst::Release { .. }) {
                region += 1;
                // The resumed finalizer continues to access its original place.
                for u in uses {
                    touch(u, region);
                }
            } else if let Inst::Call { call } = inst
                && !matches!(body.calls[call.index()].callee, Callee::Runtime(_))
            {
                region += 1;
            }
            for d in defs {
                touch(d, region);
            }
        }
        for u in extent::terminator_uses(body, bi) {
            touch(u, region);
        }
    }
    saved
}

/// The frame names, numbered densely, that each instruction, terminator and
/// block entry touches, and where control goes from each block.
struct Flow<'a> {
    body: &'a Body,
    words: usize,
    uses: Vec<u32>,
    defs: Vec<u32>,
    /// Each instruction's end in `uses` and `defs`.
    ends: Vec<(u32, u32)>,
    /// Each block's parameters, terminator uses and terminator targets.
    params: Vec<Vec<u32>>,
    exits: Vec<Vec<u32>>,
    targets: Vec<Vec<usize>>,
}

fn set(bits: &mut [u64], x: u32) {
    bits[x as usize / 64] |= 1 << (x % 64);
}
fn clear(bits: &mut [u64], x: u32) {
    bits[x as usize / 64] &= !(1 << (x % 64));
}
fn has(bits: &[u64], x: u32) -> bool {
    bits[x as usize / 64] >> (x % 64) & 1 != 0
}

impl Flow<'_> {
    fn operands(&self, inst: usize) -> (&[u32], &[u32]) {
        let (u0, d0) = if inst == 0 {
            (0, 0)
        } else {
            self.ends[inst - 1]
        };
        let (u1, d1) = self.ends[inst];
        (
            &self.uses[u0 as usize..u1 as usize],
            &self.defs[d0 as usize..d1 as usize],
        )
    }

    fn insts(&self, block: usize) -> std::ops::Range<usize> {
        let range = self.body.blocks[block].insts;
        let start = range.start as usize;
        start..start + range.get(&self.body.insts).unwrap().len()
    }

    /// Leaves in `live` what is live before block `block`'s first instruction,
    /// its parameters included, given what is live into each block (`entry`).
    /// `after` sees each instruction, last to first, with what is live after it.
    fn walk(
        &self,
        block: usize,
        entry: &[u64],
        live: &mut Vec<u64>,
        mut after: impl FnMut(usize, &[u64]),
    ) {
        let words = self.words;
        let join = |live: &mut [u64], from: usize| {
            for (w, word) in live.iter_mut().enumerate() {
                *word |= entry[from * words + w];
            }
        };
        live.clear();
        live.resize(words, 0);
        for &target in &self.targets[block] {
            join(&mut live[..], target);
        }
        for &u in &self.exits[block] {
            set(live, u);
        }
        for inst in self.insts(block).rev() {
            after(inst, &live[..]);
            let (uses, defs) = self.operands(inst);
            for &d in defs {
                clear(live, d);
            }
            for &u in uses {
                set(live, u);
            }
            // A failure edge leaves before the instruction's results exist.
            if let Some(fail) = self.body.insts[inst].fail(self.body) {
                join(&mut live[..], fail.index());
            }
        }
    }
}

/// Field assignment in progress, over the dense frame names.
struct Fields {
    classes: Vec<usize>,
    field: Vec<u32>,
    /// Names that keep a field of their own.
    pinned: Vec<bool>,
    counts: [u32; 3],
    /// Fields below the floor belong to one name each.
    floor: [u32; 3],
    busy: [Vec<u64>; 3],
}

impl Fields {
    fn own(&mut self, x: usize) {
        let class = self.classes[x];
        self.pinned[x] = true;
        self.field[x] = self.counts[class];
        self.counts[class] += 1;
    }

    fn hold(&mut self, x: usize) {
        if self.pinned[x] || self.field[x] == LOCAL {
            return;
        }
        let (busy, at) = (&mut self.busy[self.classes[x]], self.field[x]);
        if at as usize / 64 >= busy.len() {
            busy.resize(at as usize / 64 + 1, 0);
        }
        set(busy, at);
    }

    /// Gives a name without a field the lowest free one of its class.
    fn take(&mut self, x: usize) {
        if self.field[x] != LOCAL {
            return;
        }
        let class = self.classes[x];
        let busy = &mut self.busy[class];
        let mut at = self.floor[class];
        loop {
            let w = at as usize / 64;
            if w >= busy.len() {
                busy.resize(w + 1, 0);
            }
            let free = !busy[w] & (!0u64 << (at % 64));
            if free != 0 {
                at = w as u32 * 64 + free.trailing_zeros();
                break;
            }
            at = (w as u32 + 1) * 64;
        }
        set(busy, at);
        self.counts[class] = self.counts[class].max(at + 1);
        self.field[x] = at;
    }

    fn release(&mut self, x: usize) {
        if !self.pinned[x] && self.field[x] != LOCAL {
            clear(&mut self.busy[self.classes[x]], self.field[x]);
        }
    }
}

impl Registers {
    pub fn new(body: &Body) -> Self {
        let saved = saved(body);
        let mut dense = vec![LOCAL; saved.len()];
        let mut names = Vec::new();
        for name in (0..saved.len()).filter(|&name| saved[name]) {
            dense[name] = names.len() as u32;
            names.push(name);
        }
        let n = names.len();
        let blocks = body.blocks.len();
        let frame = |name: usize| Some(dense[name]).filter(|&x| x != LOCAL);
        let mut flow = Flow {
            body,
            words: n.div_ceil(64),
            uses: Vec::new(),
            defs: Vec::new(),
            ends: Vec::with_capacity(body.insts.len()),
            params: Vec::with_capacity(blocks),
            exits: Vec::with_capacity(blocks),
            targets: Vec::with_capacity(blocks),
        };
        let mut written = vec![0u32; n];
        for inst in &body.insts {
            let (uses, defs) = extent::operands(body, inst);
            flow.uses.extend(uses.into_iter().filter_map(frame));
            for d in defs.into_iter().filter_map(frame) {
                written[d as usize] += 1;
                flow.defs.push(d);
            }
            flow.ends
                .push((flow.uses.len() as u32, flow.defs.len() as u32));
        }
        for (bi, block) in body.blocks.iter().enumerate() {
            let params: Vec<u32> = block
                .params
                .get(&body.pools.values)
                .unwrap()
                .iter()
                .filter_map(|p| frame(p.index()))
                .collect();
            for &p in &params {
                written[p as usize] += 1;
            }
            flow.params.push(params);
            flow.exits.push(
                extent::terminator_uses(body, bi)
                    .into_iter()
                    .filter_map(frame)
                    .collect(),
            );
            let edge = |e: &EdgeId| body.edges[e.index()].target.index();
            flow.targets.push(match &body.terminators[bi] {
                Terminator::Jump(e) => vec![edge(e)],
                Terminator::Branch { yes, no, .. } => vec![edge(yes), edge(no)],
                Terminator::Switch {
                    arms, otherwise, ..
                } => arms
                    .get(&body.pools.arms)
                    .unwrap()
                    .iter()
                    .map(|arm| edge(&arm.edge))
                    .chain([edge(otherwise)])
                    .collect(),
                Terminator::Raise { cleanup, .. } => cleanup.iter().map(|c| c.index()).collect(),
                Terminator::Return(_) | Terminator::Propagate | Terminator::Unreachable => {
                    Vec::new()
                }
            });
        }
        let words = flow.words;
        // What is live into each block, before its parameters are written.
        let mut entry = vec![0u64; blocks * words];
        let mut live = Vec::new();
        let mut changed = true;
        while changed {
            changed = false;
            for bi in (0..blocks).rev() {
                flow.walk(bi, &entry, &mut live, |_, _| {});
                for &p in &flow.params[bi] {
                    clear(&mut live, p);
                }
                if entry[bi * words..(bi + 1) * words] != live[..] {
                    entry[bi * words..(bi + 1) * words].copy_from_slice(&live);
                    changed = true;
                }
            }
        }
        let mut fields = Fields {
            classes: names.iter().map(|&name| class(body, name)).collect(),
            field: vec![LOCAL; n],
            pinned: vec![false; n],
            counts: [0; 3],
            floor: [0; 3],
            busy: Default::default(),
        };
        for x in 0..n {
            if written[x] != 1 || blocks != 0 && has(&entry[..words], x as u32) {
                fields.own(x);
            }
        }
        fields.floor = fields.counts;
        // Reverse postorder over terminator and failure edges.
        let mut order = Vec::with_capacity(blocks);
        let mut seen = vec![false; blocks];
        let successors = |bi: usize| {
            let mut out: Vec<usize> = flow
                .insts(bi)
                .filter_map(|i| body.insts[i].fail(body))
                .map(|f| f.index())
                .collect();
            out.extend(&flow.targets[bi]);
            out
        };
        let mut stack = Vec::new();
        if blocks != 0 {
            seen[0] = true;
            stack.push((0usize, successors(0), 0usize));
        }
        while let Some(top) = stack.last_mut() {
            match top.1.get(top.2).copied() {
                Some(to) => {
                    top.2 += 1;
                    if !std::mem::replace(&mut seen[to], true) {
                        stack.push((to, successors(to), 0));
                    }
                }
                None => {
                    order.push(top.0);
                    stack.pop();
                }
            }
        }
        let mut deaths: Vec<(usize, u32)> = Vec::new();
        for &bi in order.iter().rev() {
            for class in &mut fields.busy {
                class.fill(0);
            }
            for (w, &word) in entry[bi * words..(bi + 1) * words].iter().enumerate() {
                let mut word = word;
                while word != 0 {
                    fields.hold(w * 64 + word.trailing_zeros() as usize);
                    word &= word - 1;
                }
            }
            deaths.clear();
            flow.walk(bi, &entry, &mut live, |inst, after| {
                let (uses, defs) = flow.operands(inst);
                for &x in uses.iter().chain(defs) {
                    if !has(after, x) {
                        deaths.push((inst, x));
                    }
                }
            });
            for &p in &flow.params[bi] {
                fields.take(p as usize);
            }
            for &p in &flow.params[bi] {
                if !has(&live, p) {
                    fields.release(p as usize);
                }
            }
            for inst in flow.insts(bi) {
                for &d in flow.operands(inst).1 {
                    fields.take(d as usize);
                }
                while let Some(&(_, x)) = deaths.last().filter(|death| death.0 == inst) {
                    deaths.pop();
                    fields.release(x as usize);
                }
            }
        }
        for x in 0..n {
            if fields.field[x] == LOCAL {
                fields.own(x);
            }
        }
        let mut field = vec![LOCAL; saved.len()];
        for (x, &name) in names.iter().enumerate() {
            field[name] = fields.field[x];
        }
        Self {
            class: (0..saved.len())
                .map(|name| class(body, name) as u8)
                .collect(),
            field,
            values: body.values.len(),
            counts: fields.counts,
        }
    }

    fn name(&self, name: usize, local: String) -> String {
        match self.field[name] {
            LOCAL => local,
            at => format!("f->{}[{at}]", CLASSES[self.class[name] as usize].field),
        }
    }

    pub fn value(&self, id: ValueId) -> String {
        self.name(id.index(), format!("v{}", id.0))
    }

    pub fn address(&self, id: AddressId) -> String {
        self.name(self.values + id.index(), format!("a{}", id.0))
    }

    pub fn field_end(&self, mut offset: u64) -> u64 {
        for (class, count) in CLASSES.iter().zip(self.counts) {
            if count != 0 {
                offset = offset.next_multiple_of(class.align) + class.bytes * u64::from(count);
            }
        }
        offset
    }

    pub fn fields(&self, out: &mut String) {
        for (class, count) in CLASSES.iter().zip(self.counts) {
            if count != 0 {
                writeln!(out, "{} {}[{count}];", class.ty, class.field).unwrap();
            }
        }
    }

    /// Declares the names that stay C locals.
    pub fn locals(&self, out: &mut String) {
        for name in (0..self.field.len()).filter(|&name| self.field[name] == LOCAL) {
            match name.checked_sub(self.values) {
                Some(address) => writeln!(out, "addr a{address};").unwrap(),
                None => {
                    let ty = CLASSES[self.class[name] as usize].ty;
                    writeln!(out, "{ty} v{name};").unwrap();
                }
            }
        }
    }
}
