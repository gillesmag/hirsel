//! Host-call seam for `hirsel eval`; host `Err(PureStop)` ends the run immediately without guest failure edges.
use super::pure::{Pure, PureOperation, PureScope, PureStop, PureWorkspace, frame_prices};
use super::*;
use hirsel_core_ids::DefPath;
use hirsel_core_layout::show::{Memory as ShowMemory, Node, Show};
use hirsel_core_layout::{FieldTy, PhysicalLayout, RecipeRow, TypeRef};

const MAP_KEY: [u8; 16] = [0; 16];
const CLEANUP_SLOT: u64 = 32;

pub enum EvalArgMemory<'a> {
    Heap(&'a dyn ShowMemory),
    Word([u8; 8]),
}

impl ShowMemory for EvalArgMemory<'_> {
    fn read(&self, at: u64, out: &mut [u8]) {
        match self {
            Self::Heap(mem) => mem.read(at, out),
            Self::Word(bytes) => {
                let start = at as usize;
                out.copy_from_slice(&bytes[start..start + out.len()]);
            }
        }
    }
}

pub enum EvalHostResult {
    Unit,
    Bytes(Vec<u8>),
}

pub struct EvalHostCall<'a> {
    pub def: &'a DefPath,
    pub params: &'a [Param],
    pub dest: Option<TypeId>,
    pub args: &'a [u64],
    pub mem: &'a dyn ShowMemory,
    pub module: &'a Module,
    pub recipes: &'a [RecipeRow],
}

impl EvalHostCall<'_> {
    pub fn read_bytes(&self, index: usize) -> Option<Vec<u8>> {
        let at = *self.args.get(index)?;
        let mut head = [0u8; 16];
        self.mem.read(at, &mut head);
        let data = u64::from_le_bytes(head[0..8].try_into().unwrap());
        let len = u64::from_le_bytes(head[8..16].try_into().unwrap()) as usize;
        if len == 0 {
            return Some(Vec::new());
        }
        let mut out = vec![0u8; len];
        self.mem.read(data, &mut out);
        Some(out)
    }

    pub fn show_arg(&self, index: usize) -> (Show, u64, EvalArgMemory<'_>) {
        let Some(param) = self.params.get(index) else {
            return (
                Show {
                    nodes: vec![Node::Record {
                        name: String::new(),
                        parts: vec![],
                    }],
                    root: 0,
                    offset: 0,
                },
                0,
                EvalArgMemory::Word([0; 8]),
            );
        };
        match *param {
            Param::Value(Ty::Scalar(scalar)) => {
                let show = Show::operand(
                    &self.module.types,
                    self.recipes,
                    &FieldTy::Scalar(scalar),
                    PhysicalLayout::Native64,
                );
                let word = self.args.get(index).copied().unwrap_or(0);
                (show, 0, EvalArgMemory::Word(word.to_le_bytes()))
            }
            Param::Value(Ty::Vector(vec)) => {
                let show = Show::operand(
                    &self.module.types,
                    self.recipes,
                    &FieldTy::Vector(vec),
                    PhysicalLayout::Native64,
                );
                let word = self.args.get(index).copied().unwrap_or(0);
                (show, 0, EvalArgMemory::Word(word.to_le_bytes()))
            }
            Param::Value(Ty::Ptr(_)) | Param::Own(_) | Param::Borrow { .. } => (
                Show {
                    nodes: vec![Node::Text("<ptr>".into())],
                    root: 0,
                    offset: 0,
                },
                0,
                EvalArgMemory::Word([0; 8]),
            ),
            Param::Address { place, .. } => {
                let field_ty = match place {
                    PlaceTy::Value(Ty::Scalar(s)) => FieldTy::Scalar(s),
                    PlaceTy::Value(Ty::Vector(v)) => FieldTy::Vector(v),
                    PlaceTy::Value(Ty::Ptr(_)) => {
                        return (
                            Show {
                                nodes: vec![Node::Text("<ptr>".into())],
                                root: 0,
                                offset: 0,
                            },
                            0,
                            EvalArgMemory::Word([0; 8]),
                        );
                    }
                    PlaceTy::Declared(ty) => FieldTy::Inline(TypeRef(ty.0)),
                };
                let show = Show::operand(
                    &self.module.types,
                    self.recipes,
                    &field_ty,
                    PhysicalLayout::Native64,
                );
                let base = self.args.get(index).copied().unwrap_or(0);
                (show, base, EvalArgMemory::Heap(self.mem))
            }
        }
    }
}

pub trait EvalHost {
    fn handles(&self, def: &DefPath) -> bool;
    /// Returns result and extra steps to charge; `Err(PureStop)` ends the run immediately.
    fn call(&mut self, call: &EvalHostCall<'_>) -> Result<(EvalHostResult, u64), PureStop>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum EvalStatus {
    Returned,
    OutOfTime,
    Capacity,
    Activations,
    HostMemory,
    Failed(Vec<String>),
    Stopped(PureStop),
}

#[derive(Debug)]
pub struct EvalOutcome {
    pub status: EvalStatus,
    pub steps: u64,
    pub used_bytes: u64,
    pub peak_bytes: u64,
}

struct MachineMem<'a, 'm>(&'a Machine<'m, Pure<'m>>);

impl ShowMemory for MachineMem<'_, '_> {
    fn read(&self, at: u64, out: &mut [u8]) {
        if out.is_empty() {
            return;
        }
        out.copy_from_slice(self.0.get(at, out.len()));
    }
}

impl<'m> Machine<'m, Pure<'m>> {
    pub(super) fn eval_host_handles(&self, f: FuncId) -> bool {
        let Some(host_ptr) = self.host.eval_host else {
            return false;
        };
        let func = &self.m.functions[f.index()];
        let def = &self.m.instances[func.instance.index()].definition;
        // SAFETY: `host_ptr` is uniquely borrowed for the duration of `run_eval`
        // on this single thread; no re-entrant calls into `Machine` occur while
        // `EvalHost::handles` executes.
        unsafe { (*host_ptr).handles(def) }
    }

    pub(super) fn try_eval_host(&mut self, t: &mut Task, f: FuncId, raw_args: &[u64]) -> X<bool> {
        let Some(host_ptr) = self.host.eval_host else {
            return Ok(false);
        };
        let func = &self.m.functions[f.index()];
        let def = &self.m.instances[func.instance.index()].definition;
        let sig = &self.m.signatures[func.signature.index()];
        // SAFETY: `host_ptr` is uniquely borrowed for the duration of `run_eval`
        // on this single thread; no re-entrant calls into `Machine` occur while
        // `EvalHost::handles` or `EvalHost::call` executes.
        let handled = unsafe { (*host_ptr).handles(def) };
        if !handled {
            return Ok(false);
        }
        let (dest_at, arg_words) = if sig.dest.is_some() {
            (Some(raw_args[0]), &raw_args[1..])
        } else {
            (None, raw_args)
        };
        let result = {
            let mem = MachineMem(self);
            let call = EvalHostCall {
                def,
                params: &sig.params,
                dest: sig.dest,
                args: arg_words,
                mem: &mem,
                module: self.m,
                recipes: self.recipes.as_ref(),
            };
            // SAFETY: `call` holds only shared borrows of `self`; `host_ptr` is
            // disjoint from `self`'s fields.
            unsafe { (*host_ptr).call(&call) }
        };
        let (value, extra_steps) = result.map_err(Stop::Run)?;
        if extra_steps != 0 {
            self.take_steps(t, extra_steps)?;
        }
        match value {
            EvalHostResult::Unit => {
                self.results.clear();
            }
            EvalHostResult::Bytes(bytes) => {
                let at = dest_at.ok_or(Stop::Run(PureStop::Foreign))?;
                let len = bytes.len() as u64;
                if len != 0 {
                    let charge = hirsel_core_layout::charge::seq(len, 1)
                        .ok_or(Stop::Run(PureStop::Capacity))?;
                    let limit = self.root().clone();
                    {
                        let mut state = limit.0.state.lock().unwrap();
                        if charge > state.cap - state.used {
                            return Err(Stop::Run(PureStop::Capacity));
                        }
                        state.used += charge;
                    }
                    self.peak_reserved = self.peak_reserved.max(limit.used());
                    let data = self.block_with_bytes(bytes, Some(limit), charge, None);
                    self.mem[split(data).0].class = Some(Some(Cleanup::Terminal));
                    self.store(at, 8, data);
                } else {
                    self.store(at, 8, 0);
                }
                self.store(at + 8, 8, len);
                self.store(at + 16, 8, len);
                self.results.clear();
            }
        }
        Ok(true)
    }
}

struct EvalAccount<'a> {
    prices: &'a [Option<u64>],
    root: Limit,
}

impl EvalAccount<'_> {
    fn price(&self, workspace: PureWorkspace) -> u64 {
        match workspace {
            PureWorkspace::Frame(f) => self.prices[f.index()].unwrap_or(0),
            PureWorkspace::CleanupSlots(n) => (n as u64).saturating_mul(CLEANUP_SLOT),
        }
    }
}

impl PureScope for EvalAccount<'_> {
    fn admit(&self, _: PureOperation) -> Result<(), pure::EnclosingRefusal> {
        Ok(())
    }
    fn reserve(&self, workspace: PureWorkspace) -> Result<(), pure::WorkspaceCapacity> {
        let n = self.price(workspace);
        let mut state = self.root.0.state.lock().unwrap();
        if n > state.cap - state.used {
            return Err(pure::WorkspaceCapacity);
        }
        state.used += n;
        Ok(())
    }
    fn release(&self, workspace: PureWorkspace) {
        self.root.subtract(self.price(workspace));
    }
}

pub fn run_eval(
    module: Module,
    entry: FuncId,
    steps: u64,
    bytes: u64,
    activations: usize,
    host: &mut dyn EvalHost,
) -> EvalOutcome {
    let prepared = PureModule::owned(module);
    let prices = frame_prices(&prepared);
    let account = EvalAccount {
        prices: &prices,
        root: Limit::new(bytes, None, 0),
    };
    let input = PureInput {
        limit: bytes,
        activations,
        instructions: steps,
        steps: Some(steps.saturating_add(1)),
        map_hash_key: Some(MAP_KEY),
        unit_work: true,
        ..PureInput::default()
    };
    let run = pure::run_with_eval_host(&prepared, entry, &input, &account, host);
    let taken = run.instructions.saturating_add(run.steps.saturating_sub(1));
    let status = if taken > steps {
        EvalStatus::OutOfTime
    } else {
        match run.outcome {
            Outcome::Returned(_) => EvalStatus::Returned,
            Outcome::Stopped(PureStop::OutOfTime | PureStop::Instructions) => EvalStatus::OutOfTime,
            Outcome::Stopped(PureStop::Capacity) => EvalStatus::Capacity,
            Outcome::Stopped(PureStop::Activations) => EvalStatus::Activations,
            Outcome::Stopped(PureStop::HostMemory) => EvalStatus::HostMemory,
            Outcome::Stopped(other) => EvalStatus::Stopped(other),
            Outcome::Failed(causes) => EvalStatus::Failed(causes),
        }
    };
    EvalOutcome {
        status,
        steps: taken.min(steps),
        used_bytes: run.used,
        peak_bytes: run.peak_reserved,
    }
}
