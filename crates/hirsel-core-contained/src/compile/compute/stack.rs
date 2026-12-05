//! The C stack a linked compute module can use, read from its bytes.
//!
//! wasm-ld places the stack first: `__stack_pointer` starts at [`C_STACK_BYTES`]
//! and static data starts at or above it. Every function that takes stack does so
//! with `global.get SP; i32.const N; i32.sub` and writes back either that value or
//! the frame base plus N. A call graph over direct calls and `call_indirect` (to
//! every table entry of the called type) then bounds the stack on every path from
//! an export. Anything else that touches the stack pointer is refused.
use wasmparser::Operator;

/// The C stack every compute module links with.
pub const C_STACK_BYTES: u32 = 65536;

/// Frames and calls of each function, in function index order.
pub struct CallGraph {
    frames: Vec<u64>,
    calls: Vec<Vec<u32>>,
    roots: Vec<u32>,
}

/// One function, or one bounded recursion, on the deepest path.
pub struct StackStep {
    pub functions: Vec<u32>,
    pub bytes: u64,
}

pub enum StackRefusal {
    /// The deepest path needs more than [`C_STACK_BYTES`].
    Deep { bytes: u64, path: Vec<StackStep> },
    /// A recursion the caller did not declare bounded.
    Cycle(Vec<u32>),
}

/// A function's frame and its direct callees and called table signatures. A
/// frame is `global.get SP; i32.const N; i32.sub`, kept in a local or written
/// back; the stack pointer is written only with that value or with a frame base
/// plus a constant. Any other use could move the stack by an amount no sum sees.
pub(super) fn function(
    ops: &[Operator],
    stack_pointer: Option<u32>,
) -> Result<(u64, Vec<u32>, Vec<u32>), &'static str> {
    let pointer = |index: &u32| Some(*index) == stack_pointer;
    let (mut frame, mut calls, mut types) = (0u64, Vec::new(), Vec::new());
    for (at, op) in ops.iter().enumerate() {
        match op {
            Operator::MemoryGrow { .. } => return Err("grows memory"),
            Operator::GlobalGet { global_index } if pointer(global_index) => match &ops[at + 1..] {
                [Operator::I32Const { value }, Operator::I32Sub, ..] if *value >= 0 => {
                    frame += *value as u64
                }
                _ => return Err("sizes its C stack frame at run time"),
            },
            Operator::GlobalSet { global_index } if pointer(global_index) => match &ops[..at] {
                [
                    ..,
                    Operator::GlobalGet { global_index },
                    Operator::I32Const { .. },
                    Operator::I32Sub,
                    Operator::LocalTee { .. },
                ] if pointer(global_index) => {}
                [
                    ..,
                    Operator::LocalGet { .. },
                    Operator::I32Const { .. },
                    Operator::I32Add,
                ] => {}
                _ => return Err("moves the C stack pointer by a run-time amount"),
            },
            Operator::Call { function_index } => calls.push(*function_index),
            Operator::CallIndirect { type_index, .. } => types.push(*type_index),
            _ => {}
        }
    }
    Ok((frame, calls, types))
}

impl CallGraph {
    pub(super) fn new(frames: Vec<u64>, calls: Vec<Vec<u32>>, roots: Vec<u32>) -> Self {
        Self {
            frames,
            calls,
            roots,
        }
    }

    /// Functions in the module's code section.
    pub fn functions(&self) -> usize {
        self.frames.len()
    }

    /// The deepest path from an export. `bounded` gives the activation count of a
    /// recursion whose members it accepts; every other cycle is refused.
    pub fn deepest(
        &self,
        bounded: impl Fn(&[u32]) -> Option<u32>,
    ) -> Result<(u64, Vec<StackStep>), StackRefusal> {
        let components = strongly_connected(&self.calls);
        // Tarjan yields components callees first, so every callee's depth is known.
        let mut component_of = vec![0usize; self.frames.len()];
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
            let frames: u64 = members.iter().map(|&f| self.frames[f as usize]).sum();
            cost[c] = if cyclic {
                let mut sorted = members.clone();
                sorted.sort_unstable();
                let activations = bounded(&sorted).ok_or(StackRefusal::Cycle(sorted))?;
                frames * u64::from(activations)
            } else {
                frames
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
        let start = self
            .roots
            .iter()
            .map(|&f| component_of[f as usize])
            .max_by_key(|&c| depth[c]);
        let Some(start) = start else {
            return Ok((0, Vec::new()));
        };
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(c) = at {
            let mut functions = components[c].clone();
            functions.sort_unstable();
            path.push(StackStep {
                functions,
                bytes: cost[c],
            });
            at = next[c];
        }
        let bytes = depth[start];
        if bytes > u64::from(C_STACK_BYTES) {
            return Err(StackRefusal::Deep { bytes, path });
        }
        Ok((bytes, path))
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
