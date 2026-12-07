//! The Wasm32 leg: the compute path (W3, W4, P5) through the compute ABI's
//! `hc_*` exports. An entry takes its argument words as its wire input and
//! returns its result words; a module the path refuses is a failure.
//!
//! Beside the outcome, each call compares what Eval's `Report` says about
//! memory and cleanup: `used`, the root's live bytes once the call has
//! returned or failed, less the result sequence the boundary holds; and
//! `trace`, the ids of the resources whose cleanup started, in order. A skipped or leaked drop leaves bytes in `used`; a drop run twice
//! repeats an id in `trace` (and refunds twice); a misordered one permutes it.
use super::exec::{
    CallSpec, Cause, CauseSite, MAP_KEY_HI, MAP_KEY_LO, Outcome, describe_outcome, outcomes_match,
};
use hirsel_core_contained::wasmtime::{
    Engine, Instance, Memory, Module as WasmModule, Store, TypedFunc,
};
use hirsel_core_driver::compute::{
    ComputeKit, ComputeProfile, EngineDepth, ModuleBuild, Observe, has_f, link_module,
};
use hirsel_core_eval as eval;
use hirsel_core_ir::{Callee, FuncId, Identity, Inst, Module as IrModule, Terminator, Ty};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    sync::Mutex,
};

/// One call as G1 compares it: its outcome, and unless it stopped, the bytes
/// it left used and its cleanup trace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Observed {
    pub outcome: Outcome,
    pub used: u64,
    pub trace: Vec<u64>,
}

impl Observed {
    /// A stop ends the run where it is, so only its kind is compared.
    fn new(outcome: Outcome, used: u64, trace: Vec<u64>) -> Self {
        match outcome {
            Outcome::Stopped(_) => Self {
                outcome,
                used: 0,
                trace: Vec::new(),
            },
            outcome => Self {
                outcome,
                used,
                trace,
            },
        }
    }

    pub fn matches(&self, other: &Self) -> bool {
        outcomes_match(&self.outcome, &other.outcome)
            && self.used == other.used
            && self.trace == other.trace
    }

    /// As a `; run` line writes it: `OUTCOME | used N | trace a, b`.
    pub fn describe(&self) -> String {
        let trace: Vec<String> = self.trace.iter().map(u64::to_string).collect();
        format!(
            "{} | used {} | trace {}",
            describe_outcome(&self.outcome),
            self.used,
            trace.join(", ")
        )
    }
}

/// Each call's outcome, `used` and `trace` on Eval.
pub fn run_eval_observed(module: &IrModule, calls: &[CallSpec]) -> Vec<Observed> {
    calls
        .iter()
        .map(|call| {
            let args = super::exec::eval_args(module, call);
            let run = eval::run(module, call.func, &args, call.limit);
            let outcome = super::exec::eval_outcome(module, call, &run);
            Observed::new(outcome, run.used, run.trace)
        })
        .collect()
}

/// What G1 exercised: the modules by whether they hold an F function and how
/// the lowering took them, and over the modules it lowered, the instructions,
/// runtime operations, raises and outcomes their compared calls reached.
#[derive(Default)]
pub struct Census {
    pub modules: BTreeMap<String, usize>,
    pub insts: BTreeMap<String, usize>,
    pub outcomes: BTreeMap<String, usize>,
    /// S4: D functions by their proven engine depth over the classifier's estimate.
    pub engine: BTreeMap<String, usize>,
    /// The largest of those ratios and the function it was read on.
    pub engine_max: Option<(f64, String)>,
    /// The largest proven depth less its estimate: the callee tail W2.3 omits.
    pub engine_gap: Option<(u64, String)>,
}

/// Bucket each D function's S2 depth against the W2.3 estimate.
fn engine_census(module: &IrModule, lowered: &BTreeSet<FuncId>, depths: &[EngineDepth]) {
    let mut guard = CENSUS.lock().unwrap();
    let c = guard.get_or_insert_with(Census::default);
    let bodies = lowered.len();
    *c.engine
        .entry("no linked body or no estimate".to_owned())
        .or_default() += bodies - depths.len();
    for d in depths {
        let ratio = d.proven as f64 / d.estimate.max(1) as f64;
        let bucket = match ratio {
            r if r < 1.0 => "ratio < 1",
            r if r < 2.0 => "ratio 1..2",
            r if r < 4.0 => "ratio 2..4",
            r if r < 8.0 => "ratio 4..8",
            _ => "ratio >= 8",
        };
        tally(&mut c.engine, bucket.to_owned());
        let f = &module.functions[d.function.index()];
        let name = || {
            format!(
                "{} ({} over {} bytes)",
                module.render_instance(f.instance),
                d.proven,
                d.estimate
            )
        };
        if c.engine_max.as_ref().is_none_or(|(max, _)| ratio > *max) {
            c.engine_max = Some((ratio, name()));
        }
        let gap = d.proven.saturating_sub(d.estimate);
        if c.engine_gap.as_ref().is_none_or(|(max, _)| gap > *max) {
            c.engine_gap = Some((gap, name()));
        }
    }
}

pub static CENSUS: Mutex<Option<Census>> = Mutex::new(None);

fn tally(map: &mut BTreeMap<String, usize>, key: String) {
    *map.entry(key).or_default() += 1;
}

/// The variant name of a `Debug` rendering.
fn variant(debug: String) -> String {
    debug
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Census of one module: over a lowered one, only the functions the exports
/// reach, which are the ones `compute::lowered` emits.
fn census(
    module: &IrModule,
    result: &Result<(Vec<Observed>, BTreeSet<FuncId>), String>,
    results: &[usize],
) {
    let mut guard = CENSUS.lock().unwrap();
    let c = guard.get_or_insert_with(Census::default);
    let f = if has_f(module) { "F" } else { "no F" };
    let how = if result.is_ok() { "lowered" } else { "refused" };
    tally(&mut c.modules, format!("{f}: {how}"));
    let Ok((observed, lowered)) = result else {
        return;
    };
    for body in lowered
        .iter()
        .filter_map(|f| module.functions[f.index()].body.as_ref())
    {
        for inst in &body.insts {
            let name = match inst {
                Inst::Call { call } => match body.calls[call.index()].callee {
                    Callee::Runtime(op) => format!("Call Runtime {}", variant(format!("{op:?}"))),
                    callee => format!("Call {}", variant(format!("{callee:?}"))),
                },
                inst => variant(format!("{inst:?}")),
            };
            tally(&mut c.insts, name);
        }
        for t in &body.terminators {
            if let Terminator::Raise { cause, .. } = t {
                tally(
                    &mut c.insts,
                    format!("Raise {}", variant(format!("{cause:?}"))),
                );
            }
        }
    }
    for (o, &n) in observed.iter().zip(results) {
        let kind = match &o.outcome {
            Outcome::Returned(_) => format!("Returned, {n} results"),
            Outcome::Failed(causes) => {
                let kinds: Vec<u32> = causes.iter().map(|c| c.kind).collect();
                format!("Failed {kinds:?}")
            }
            Outcome::Stopped(s) => format!("Stopped {s}"),
        };
        tally(&mut c.outcomes, kind);
    }
}

const OK: u32 = 0;
const GUEST_FAILURE: u32 = 2;
const RUN_STOP: u32 = 3;
const END: u32 = 6;
/// A run stop's detail (`abi.h` `enum Detail`).
const HOST_MEMORY: u32 = 32;
const NULL_WALK: u32 = 33;

/// One instance of a words-boundary module. With an [`Observe`] (a traced
/// build), each call also reads its `used` and `trace`.
pub struct Hc {
    store: Store<()>,
    memory: Memory,
    control: u32,
    observe: Option<Observe>,
    sites: Vec<CauseSite>,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
}

impl Hc {
    pub fn new(
        bytes: &[u8],
        observe: Option<Observe>,
        sites: Vec<CauseSite>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut store = Store::new(&Engine::default(), ());
        let module = WasmModule::new(store.engine(), bytes)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("missing exported memory")?;
        let control: TypedFunc<(), u32> = instance.get_typed_func(&mut store, "hc_control")?;
        let control = control.call(&mut store, ())?;
        Ok(Self {
            begin: instance.get_typed_func(&mut store, "hc_begin")?,
            run: instance.get_typed_func(&mut store, "hc_run")?,
            detail: instance.get_typed_func(&mut store, "hc_detail")?,
            release: instance.get_typed_func(&mut store, "hc_release")?,
            store,
            memory,
            control,
            observe,
            sites,
        })
    }

    fn u32_at(&self, at: u32) -> Result<u32, Box<dyn Error>> {
        let mut word = [0u8; 4];
        self.memory.read(&self.store, at as usize, &mut word)?;
        Ok(u32::from_le_bytes(word))
    }

    fn u64_at(&self, at: u32) -> Result<u64, Box<dyn Error>> {
        let mut word = [0u8; 8];
        self.memory.read(&self.store, at as usize, &mut word)?;
        Ok(u64::from_le_bytes(word))
    }

    /// The charge of the heap block whose payload is at `payload`: compact
    /// blocks store `charge32` at `payload - 8` (`tag` at `payload - 4` has
    /// bit 1 clear); extended blocks store `block | 2` at `payload - 4` and a
    /// `u64` charge at `block + 16`.
    fn charge(&self, payload: u32) -> Result<u64, Box<dyn Error>> {
        let word = self.u32_at(payload - 4)?;
        if (word & 2) != 0 {
            let block = word & !7;
            self.u64_at(block + 16)
        } else {
            Ok(u64::from(self.u32_at(payload - 8)?))
        }
    }

    /// After `hc_run`: the root's bytes in use, less the charge of the result
    /// sequence the boundary holds past the call (a failure chain's cells stay
    /// the root's, as Eval counts them), and the cleanup trace.
    fn observed(&self, limit: u64) -> Result<(u64, Vec<u64>), Box<dyn Error>> {
        let Some(o) = &self.observe else {
            return Ok((0, Vec::new()));
        };
        let mut used = limit.wrapping_sub(self.u64_at(o.root_bytes + 8)?);
        let result = self.u32_at(o.result_bytes)?;
        if result != 0 {
            used = used.wrapping_sub(self.charge(result)?);
        }
        let Some((words, count)) = o.trace else {
            return Ok((used, Vec::new()));
        };
        let count = u64::from(self.u32_at(count)?);
        if count > o.trace_cap {
            return Err(
                format!("{count} trace words overflow the {} recorded", o.trace_cap).into(),
            );
        }
        let trace = (0..count as u32)
            .map(|i| self.u64_at(words + 8 * i))
            .collect::<Result<_, _>>()?;
        Ok((used, trace))
    }

    /// Word `i` of the control record.
    fn control(&self, i: u32) -> Result<u32, Box<dyn Error>> {
        let mut word = [0u8; 4];
        self.memory
            .read(&self.store, (self.control + 4 * i) as usize, &mut word)?;
        Ok(u32::from_le_bytes(word))
    }

    pub fn invoke(
        &mut self,
        entry: u32,
        args: &[u64],
        results: &[Ty],
        bytes_limit: u64,
        steps: u64,
    ) -> Result<Observed, Box<dyn Error>> {
        let stopped = |s: String| -> Result<Observed, Box<dyn Error>> {
            Ok(Observed::new(Outcome::Stopped(s), 0, Vec::new()))
        };
        let input: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
        let begun = self.begin.call(
            &mut self.store,
            (
                entry,
                input.len() as u32,
                bytes_limit,
                steps,
                MAP_KEY_LO,
                MAP_KEY_HI,
            ),
        );
        match begun {
            Ok(OK) => {}
            Ok(RUN_STOP) => return stopped(self.run_stop("hc_begin")?),
            Ok(other) => return Err(format!("hc_begin returned {other}").into()),
            Err(trap) => return stopped(format!("WasmTrap({trap})")),
        }
        let at = self.control(2)?;
        self.memory.write(&mut self.store, at as usize, &input)?;
        if let Some((_, count)) = self.observe.as_ref().and_then(|o| o.trace) {
            self.memory
                .write(&mut self.store, count as usize, &[0; 4])?;
        }
        let status = match self.run.call(&mut self.store, ()) {
            Ok(status) => status,
            Err(trap) => return stopped(format!("WasmTrap({trap})")),
        };
        let (used, trace) = match status {
            OK | GUEST_FAILURE => self.observed(bytes_limit)?,
            _ => (0, Vec::new()),
        };
        let outcome = match status {
            OK => {
                let (at, length) = (self.control(4)?, self.control(5)?);
                let mut bytes = vec![0u8; length as usize];
                self.memory.read(&self.store, at as usize, &mut bytes)?;
                if bytes.len() != 8 * results.len() {
                    return Err(format!(
                        "{} result bytes for {} results",
                        bytes.len(),
                        results.len()
                    )
                    .into());
                }
                Outcome::Returned(
                    bytes
                        .chunks(8)
                        .zip(results)
                        .map(|(w, &ty)| {
                            eval::observed(ty, u64::from_le_bytes(w.try_into().unwrap()))
                        })
                        .collect(),
                )
            }
            GUEST_FAILURE => {
                let mut causes = Vec::new();
                for i in 0.. {
                    match self.detail.call(&mut self.store, i)? {
                        OK => {
                            let offset = self.control(4)?;
                            let len = self.control(5)?;
                            if len != 32 {
                                return Err(format!("invalid detail record size {len}").into());
                            }
                            let kind = self.control(6)? - 1;
                            let site_word = self.control(7)?;
                            let site = if site_word == 0 {
                                CauseSite::None
                            } else if let Some(resolved) = self.sites.get(site_word as usize - 1) {
                                resolved.clone()
                            } else {
                                CauseSite::Raw(u64::from(site_word))
                            };
                            let a = self.u64_at(offset + 8)?;
                            let b = self.u64_at(offset + 16)?;
                            causes.push(Cause { kind, site, a, b });
                        }
                        END => break,
                        other => return Err(format!("hc_detail returned {other}").into()),
                    }
                }
                Outcome::Failed(causes)
            }
            // The stop's detail is published in control word 6 (`abi.h`).
            RUN_STOP => return stopped(self.run_stop("hc_run")?),
            other => return Err(format!("hc_run returned {other}").into()),
        };
        match self.release.call(&mut self.store, ())? {
            OK => Ok(Observed::new(outcome, used, trace)),
            other => Err(format!("hc_release returned {other}").into()),
        }
    }

    fn run_stop(&mut self, op: &str) -> Result<String, Box<dyn Error>> {
        match self.control(6)? {
            HOST_MEMORY => Ok("HostMemory".into()),
            NULL_WALK => Ok("Null".into()),
            detail => Err(format!("{op} stopped with detail {detail}").into()),
        }
    }
}

/// Each call as the Wasm32 leg observed it, or the path's refusal of the module.
pub fn run_wasm_module(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<Vec<Observed>, Box<dyn Error>> {
    let arity: Vec<usize> = calls
        .iter()
        .map(|c| {
            let f = &module.functions[c.func.index()];
            module.signatures[f.signature.index()].results.len()
        })
        .collect();
    let result = run_lowered(module, exports, calls, kit, profile);
    census(
        module,
        &result.as_ref().map(Clone::clone).map_err(|e| e.to_string()),
        &arity,
    );
    result.map(|(observed, _)| observed)
}

fn run_lowered(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<(Vec<Observed>, BTreeSet<FuncId>), Box<dyn Error>> {
    // The release build, whose partitions hold many bodies (P1), and every
    // body in its own object, so each call between bodies crosses objects
    // (P2, P4); built on one worker and on four, the bytes are the same (P6,
    // G6), and both builds reach the same outcomes, `used` and trace.
    let traced = ModuleBuild {
        trace: true,
        ..hirsel_core_driver::compute::module_build(hirsel_compiler_id::IDENTITY.0)
    };
    let release = link_module(module, exports, kit, profile, &traced)?;
    engine_census(module, &release.lowered, &release.depths);
    let split = |workers| ModuleBuild {
        bound: 1,
        workers,
        ..traced
    };
    let apart = link_module(module, exports, kit, profile, &split(4))?;
    if link_module(module, exports, kit, profile, &split(1))?.wasm != apart.wasm {
        return Err("the module links to different bytes on 1 and 4 workers".into());
    }
    let out = run_calls(module, exports, calls, &release.wasm, &release.observe)?;
    let apart = run_calls(module, exports, calls, &apart.wasm, &apart.observe)?;
    // A trap's message names code offsets, which differ between the builds.
    let outcome = |o: &Observed| match &o.outcome {
        Outcome::Stopped(stop) => Outcome::Stopped(variant(stop.clone())),
        _ => o.outcome.clone(),
    };
    let kind = |o: &Observed| (outcome(o), o.used, o.trace.clone());
    if !out.iter().map(kind).eq(apart.iter().map(kind)) {
        return Err(format!(
            "the release build reached {out:?}, the build of one body per object {apart:?}"
        )
        .into());
    }
    Ok((out, release.lowered))
}

fn wasm_site_table(module: &IrModule) -> Vec<CauseSite> {
    let map = hirsel_llvm_lazy::core::compute::sites(module);
    let mut table = vec![CauseSite::None; map.len()];
    for ((item, offset), id) in map {
        table[id as usize - 1] = CauseSite::At {
            item: module.items[item as usize].to_string(),
            offset,
        };
    }
    table
}

fn run_calls(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    wasm: &[u8],
    observe: &Observe,
) -> Result<Vec<Observed>, Box<dyn Error>> {
    let sites = wasm_site_table(module);
    let mut hc = Hc::new(wasm, Some(observe.clone()), sites.clone())?;
    let export_ids: BTreeMap<Identity, u32> = exports.iter().cloned().zip(0..).collect();
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let id = export_ids[&module.identity(f.instance)];
        let outcome = hc.invoke(id, &call.args, &s.results, call.limit, call.steps)?;
        if matches!(outcome.outcome, Outcome::Stopped(_)) {
            hc = Hc::new(wasm, Some(observe.clone()), sites.clone())?;
        }
        out.push(outcome);
    }
    Ok(out)
}
