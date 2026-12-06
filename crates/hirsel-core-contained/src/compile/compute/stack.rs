//! The C stack a linked compute module can use, read from its bytes.
//!
//! wasm-ld places the stack first: `__stack_pointer` starts at [`C_STACK_BYTES`]
//! and static data starts at or above it. Every function that takes stack does so
//! with `global.get SP; i32.const N; i32.sub`. A function writes that value back
//! once, outside every block, keeping it as its frame base in a local it never
//! writes again, and restores the stack pointer only to that base plus the same N.
//! A call graph over direct calls and `call_indirect` (to
//! every table entry of the called type) then bounds the stack on every path from
//! an export. Anything else that touches the stack pointer is refused.
//!
//! The engine runs every activation on its own call stack too (V2 S2). Each
//! function is charged [`ENGINE_FRAME_BYTES`] plus [`ENGINE_SLOT_BYTES`] per
//! parameter, local and operand stack slot, and the deepest chain from an export
//! must fit [`ENGINE_STACK_BUDGET`].
use wasmparser::Operator;

/// The C stack every compute module links with.
pub const C_STACK_BYTES: u32 = 65536;

/// S2.1's base charge per activation: 42 slots of 16 bytes. Safari Worker depths
/// in G0 fit `capacity / (42 + slots)` exactly (`wasm32-v2-g0-engine-probe.md`).
pub const ENGINE_FRAME_BYTES: u64 = 672;
/// S2.1's charge per parameter, local and operand slot; 16 bytes covers `v128`.
pub const ENGINE_SLOT_BYTES: u64 = 16;
/// S2.4: at most a quarter of the smallest Wasm chain G0 measured, in S2.1's
/// units. The smallest is a Safari Worker under a 200-frame JS caller: 376 frames
/// of 20 slots (Playwright WebKit 26.6, 372,992 bytes) and 508 frames of 4 slots
/// (Safari 27.2, 373,888 bytes). A quarter is 93,248 and 93,472; 91 KiB is below both.
pub const ENGINE_STACK_BUDGET: u64 = 91 << 10;

/// Frames and calls of each function, in function index order.
pub struct CallGraph {
    frames: Vec<u64>,
    engine: Vec<u64>,
    calls: Vec<Vec<u32>>,
    roots: Vec<u32>,
}

/// One function, or one bounded recursion, on the deepest path.
#[derive(Debug)]
pub struct StackStep {
    pub functions: Vec<u32>,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum StackRefusal {
    /// The deepest path needs more than [`C_STACK_BYTES`].
    Deep { bytes: u64, path: Vec<StackStep> },
    /// A recursion the caller did not declare bounded.
    Cycle(Vec<u32>),
    /// The deepest path needs more engine stack than [`ENGINE_STACK_BUDGET`].
    Engine { bytes: u64, path: Vec<StackStep> },
}

/// S2 on a module: its deepest engine path and each function's own depth.
pub struct EngineStack {
    pub bytes: u64,
    pub path: Vec<StackStep>,
    /// `d(f)` of S2.2, in function index order.
    pub depth: Vec<u64>,
}

/// One function's S2.1 charge: `locals` counts its parameters and declared locals.
pub fn engine_weight(locals: u32, operand_height: u32) -> u64 {
    ENGINE_FRAME_BYTES + ENGINE_SLOT_BYTES * (u64::from(locals) + u64::from(operand_height))
}

/// A component walk: every component's cost, depth and deepest callee component.
struct Walk {
    components: Vec<Vec<u32>>,
    component_of: Vec<usize>,
    cost: Vec<u64>,
    depth: Vec<u64>,
    next: Vec<Option<usize>>,
}

/// A function's frame and its direct callees and called table signatures. A
/// frame is `global.get SP; i32.const N; i32.sub`, kept in a local or written
/// back. Any other use could move the stack by an amount no sum sees.
///
/// The stack pointer is written in two shapes only. The prologue
/// `global.get SP; i32.const N; i32.sub; local.tee B; global.set SP` comes once,
/// outside every block, so it runs at most once and every later operator runs
/// after it; a loop around it would lower the pointer by N on each pass, and a
/// branch past it would reach the restore without it. The restore
/// `local.get B; i32.const N; i32.add; global.set SP` follows it with the same
/// `B` and `N`, and `B` is never written after the prologue, so the restore
/// gives back exactly the pointer the function was entered with.
///
/// A leaf whose frame fits LLVM's red zone never writes the pointer back and may
/// keep it in a local: `global.get SP; local.set L`, then `local.get L;
/// i32.const N; i32.sub`. Every read of `L` must size a frame that way until `L`
/// is set again, and no branch may come between, so no path reaches a later read
/// of `L` without passing that set.
pub(super) fn function(
    ops: &[Operator],
    stack_pointer: Option<u32>,
) -> Result<(u64, Vec<u32>, Vec<u32>), &'static str> {
    let pointer = |index: &u32| Some(*index) == stack_pointer;
    let (mut frame, mut calls, mut types) = (0u64, Vec::new(), Vec::new());
    let mut kept: Option<u32> = None;
    // The prologue's frame base local and frame size, once it has run.
    let mut base: Option<(u32, i32)> = None;
    let mut depth = 0usize;
    let sized = |rest: &[Operator]| match rest {
        [Operator::I32Const { value }, Operator::I32Sub, ..] if *value >= 0 => Some(*value as u64),
        _ => None,
    };
    for (at, op) in ops.iter().enumerate() {
        match op {
            Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } => depth += 1,
            Operator::End => depth = depth.saturating_sub(1),
            _ => {}
        }
        if let Operator::LocalSet { local_index } | Operator::LocalTee { local_index } = op
            && base.is_some_and(|(b, _)| b == *local_index)
        {
            return Err("writes its C stack frame base after the prologue");
        }
        match op {
            Operator::MemoryGrow { .. } => return Err("grows memory"),
            Operator::GlobalGet { global_index } if pointer(global_index) => {
                match (sized(&ops[at + 1..]), &ops[at + 1..]) {
                    (Some(bytes), _) => frame += bytes,
                    (None, [Operator::LocalSet { local_index }, ..]) if kept.is_none() => {
                        kept = Some(*local_index)
                    }
                    _ => return Err("sizes its C stack frame at run time"),
                }
            }
            Operator::LocalGet { local_index } if kept == Some(*local_index) => {
                frame += sized(&ops[at + 1..])
                    .ok_or("uses its kept C stack pointer other than to size a frame")?;
            }
            Operator::LocalSet { local_index } | Operator::LocalTee { local_index }
                if kept == Some(*local_index)
                    && !matches!(ops[at - 1], Operator::GlobalGet { global_index } if pointer(&global_index)) =>
            {
                kept = None
            }
            // Only a branch reaches code past the next set without passing it.
            Operator::If { .. }
            | Operator::Else
            | Operator::Br { .. }
            | Operator::BrIf { .. }
            | Operator::BrTable { .. }
                if kept.is_some() =>
            {
                return Err("keeps its C stack pointer in a local across a branch");
            }
            Operator::GlobalSet { global_index } if pointer(global_index) => match &ops[..at] {
                [
                    ..,
                    Operator::GlobalGet { global_index },
                    Operator::I32Const { value },
                    Operator::I32Sub,
                    Operator::LocalTee { local_index },
                ] if pointer(global_index) => {
                    if base.is_some() || depth != 0 {
                        return Err("lowers the C stack pointer other than once on entry");
                    }
                    base = Some((*local_index, *value));
                }
                [
                    ..,
                    Operator::LocalGet { local_index },
                    Operator::I32Const { value },
                    Operator::I32Add,
                ] if base == Some((*local_index, *value)) => {}
                _ => return Err("sets the C stack pointer other than to its frame or its base"),
            },
            Operator::Call { function_index } => calls.push(*function_index),
            Operator::CallIndirect { type_index, .. } => types.push(*type_index),
            _ => {}
        }
    }
    Ok((frame, calls, types))
}

impl CallGraph {
    pub(super) fn new(
        frames: Vec<u64>,
        engine: Vec<u64>,
        calls: Vec<Vec<u32>>,
        roots: Vec<u32>,
    ) -> Self {
        Self {
            frames,
            engine,
            calls,
            roots,
        }
    }

    /// Functions in the module's code section.
    pub fn functions(&self) -> usize {
        self.frames.len()
    }

    /// Each component's cost under `weights` and its deepest path to a leaf.
    fn walk(
        &self,
        weights: &[u64],
        bounded: impl Fn(&[u32]) -> Option<u32>,
    ) -> Result<Walk, StackRefusal> {
        let components = strongly_connected(&self.calls);
        // Tarjan yields components callees first, so every callee's depth is known.
        let mut component_of = vec![0usize; weights.len()];
        for (c, members) in components.iter().enumerate() {
            for &f in members {
                component_of[f as usize] = c;
            }
        }
        let mut depth = vec![0u64; components.len()];
        let mut next = vec![None; components.len()];
        let mut cost = vec![0u64; components.len()];
        for (c, members) in components.iter().enumerate() {
            let cyclic = members.len() > 1 || self.calls[members[0] as usize].contains(&members[0]);
            let weight: u64 = members.iter().map(|&f| weights[f as usize]).sum();
            cost[c] = if cyclic {
                let mut sorted = members.clone();
                sorted.sort_unstable();
                let activations = bounded(&sorted).ok_or(StackRefusal::Cycle(sorted))?;
                weight * u64::from(activations)
            } else {
                weight
            };
            let mut best = (0, None);
            for &f in members {
                for &callee in &self.calls[f as usize] {
                    let d = component_of[callee as usize];
                    if d != c && depth[d] > best.0 {
                        best = (depth[d], Some(d));
                    }
                }
            }
            depth[c] = cost[c] + best.0;
            next[c] = best.1;
        }
        Ok(Walk {
            components,
            component_of,
            cost,
            depth,
            next,
        })
    }

    /// The deepest path from an export under `walk`.
    fn root_path(&self, walk: &Walk) -> (u64, Vec<StackStep>) {
        let start = self
            .roots
            .iter()
            .map(|&f| walk.component_of[f as usize])
            .max_by_key(|&c| walk.depth[c]);
        let Some(start) = start else {
            return (0, Vec::new());
        };
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(c) = at {
            let mut functions = walk.components[c].clone();
            functions.sort_unstable();
            path.push(StackStep {
                functions,
                bytes: walk.cost[c],
            });
            at = walk.next[c];
        }
        (walk.depth[start], path)
    }

    /// The deepest path from an export. `bounded` gives the activation count of a
    /// recursion whose members it accepts; every other cycle is refused.
    pub fn deepest(
        &self,
        bounded: impl Fn(&[u32]) -> Option<u32>,
    ) -> Result<(u64, Vec<StackStep>), StackRefusal> {
        let walk = self.walk(&self.frames, bounded)?;
        let (bytes, path) = self.root_path(&walk);
        if bytes > u64::from(C_STACK_BYTES) {
            return Err(StackRefusal::Deep { bytes, path });
        }
        Ok((bytes, path))
    }

    /// S2: every chain of calls from an export fits [`ENGINE_STACK_BUDGET`]. The
    /// module holds no tail call, so every cycle edge is a `call` or
    /// `call_indirect` that grows the engine stack; a cycle is refused unless
    /// `bounded` gives its activation count, as for [`Self::deepest`].
    pub fn engine(
        &self,
        bounded: impl Fn(&[u32]) -> Option<u32>,
    ) -> Result<EngineStack, StackRefusal> {
        let walk = self.walk(&self.engine, bounded)?;
        let (bytes, path) = self.root_path(&walk);
        if bytes > ENGINE_STACK_BUDGET {
            return Err(StackRefusal::Engine { bytes, path });
        }
        let depth = walk.component_of.iter().map(|&c| walk.depth[c]).collect();
        Ok(EngineStack { bytes, path, depth })
    }
}

/// Tarjan's algorithm without recursion; components come out callees first.
fn strongly_connected(calls: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let n = calls.len();
    let mut index = vec![u32::MAX; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut components = Vec::new();
    let mut counter = 0;
    for root in 0..n {
        if index[root] != u32::MAX {
            continue;
        }
        let mut work = vec![(root, 0usize)];
        while let Some(&(v, edge)) = work.last() {
            if index[v] == u32::MAX {
                index[v] = counter;
                low[v] = counter;
                counter += 1;
                stack.push(v as u32);
                on_stack[v] = true;
            }
            if let Some(&w) = calls[v].get(edge) {
                work.last_mut().unwrap().1 += 1;
                let w = w as usize;
                if index[w] == u32::MAX {
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut members = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w as usize] = false;
                    members.push(w);
                    if w as usize == v {
                        break;
                    }
                }
                components.push(members);
            }
        }
    }
    components
}
