//! `--dform`: the V2 D path (W3, P5) against Eval through the compute ABI's
//! `hc_*` exports. An entry takes its argument words as its wire input and
//! returns its result words; a module the path refuses names its owning lane.
use super::exec::{CallSpec, MAP_KEY_HI, MAP_KEY_LO, Outcome};
use hirsel_core_contained::wasmtime::{
    Engine, Instance, Memory, Module as WasmModule, Store, TypedFunc,
};
use hirsel_core_driver::compute::{
    ComputeKit, ComputeProfile, DformBuild, EngineDepth, dform_has_f, link_dform,
};
use hirsel_core_eval as eval;
use hirsel_core_ir::{Callee, Identity, Inst, Module as IrModule, Terminator, Ty};
use std::{collections::BTreeMap, error::Error, sync::Mutex};

/// What G1 exercised: the modules by whether they hold an F function and how
/// the D path took them, and over the modules it lowered, the instructions,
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
fn engine_census(module: &IrModule, depths: &[EngineDepth]) {
    let mut guard = CENSUS.lock().unwrap();
    let c = guard.get_or_insert_with(Census::default);
    let bodies = module.functions.iter().filter(|f| f.body.is_some()).count();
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

fn census(module: &IrModule, result: &Result<Vec<Outcome>, String>, results: &[usize]) {
    let mut guard = CENSUS.lock().unwrap();
    let c = guard.get_or_insert_with(Census::default);
    let f = if dform_has_f(module) { "F" } else { "no F" };
    let how = match result {
        Ok(_) => "lowered".to_owned(),
        Err(e) => refusal_owner(e).map_or("error".to_owned(), |o| format!("refused {o}")),
    };
    tally(&mut c.modules, format!("{f}: {how}"));
    let Ok(outcomes) = result else { return };
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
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
    for (o, &n) in outcomes.iter().zip(results) {
        let kind = match o {
            Outcome::Returned(_) => format!("Returned, {n} results"),
            Outcome::Failed(k) => format!("Failed {k:?}"),
            Outcome::Stopped(s) => format!("Stopped {s}"),
        };
        tally(&mut c.outcomes, kind);
    }
}

/// The owner a refusal names, from the D path's `refused L3x:` error.
pub fn refusal_owner(error: &str) -> Option<&str> {
    let at = error.find("refused L3")?;
    error[at + "refused ".len()..].split(':').next()
}

const OK: u32 = 0;
const GUEST_FAILURE: u32 = 2;
const RUN_STOP: u32 = 3;
const END: u32 = 6;

struct Hc {
    store: Store<()>,
    memory: Memory,
    control: u32,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
}

impl Hc {
    fn new(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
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
        })
    }

    /// Word `i` of the control record.
    fn control(&self, i: u32) -> Result<u32, Box<dyn Error>> {
        let mut word = [0u8; 4];
        self.memory
            .read(&self.store, (self.control + 4 * i) as usize, &mut word)?;
        Ok(u32::from_le_bytes(word))
    }

    fn invoke(
        &mut self,
        entry: u32,
        args: &[u64],
        results: &[Ty],
        bytes_limit: u64,
    ) -> Result<Outcome, Box<dyn Error>> {
        let input: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
        let begun = self.begin.call(
            &mut self.store,
            (
                entry,
                input.len() as u32,
                bytes_limit,
                u64::MAX,
                MAP_KEY_LO,
                MAP_KEY_HI,
            ),
        );
        match begun {
            Ok(OK) => {}
            Ok(RUN_STOP) => return Ok(Outcome::Stopped("HostMemory".into())),
            Ok(other) => return Err(format!("hc_begin returned {other}").into()),
            Err(trap) => return Ok(Outcome::Stopped(format!("WasmTrap({trap})"))),
        }
        let at = self.control(2)?;
        self.memory.write(&mut self.store, at as usize, &input)?;
        let status = match self.run.call(&mut self.store, ()) {
            Ok(status) => status,
            Err(trap) => return Ok(Outcome::Stopped(format!("WasmTrap({trap})"))),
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
                let mut kinds = Vec::new();
                for i in 0.. {
                    match self.detail.call(&mut self.store, i)? {
                        OK => kinds.push(self.control(6)? - 1),
                        END => break,
                        other => return Err(format!("hc_detail returned {other}").into()),
                    }
                }
                Outcome::Failed(kinds)
            }
            RUN_STOP => return Ok(Outcome::Stopped("HostMemory".into())),
            other => return Err(format!("hc_run returned {other}").into()),
        };
        match self.release.call(&mut self.store, ())? {
            OK => Ok(outcome),
            other => Err(format!("hc_release returned {other}").into()),
        }
    }
}

/// Each call's outcome on the D path, or the D path's refusal of the module.
pub fn run_dform_module(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<Vec<Outcome>, Box<dyn Error>> {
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
        &result.as_ref().map(Vec::clone).map_err(|e| e.to_string()),
        &arity,
    );
    result
}

fn run_lowered(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<Vec<Outcome>, Box<dyn Error>> {
    // The release build, whose partitions hold many bodies (P1), and every
    // body in its own object, so each call between bodies crosses objects
    // (P2, P4); built on one worker and on four, the bytes are the same (P6,
    // G6), and both builds reach the same outcomes.
    let release = link_dform(module, exports, kit, profile, &DformBuild::new())?;
    engine_census(module, &release.depths);
    let split = |workers| DformBuild {
        bound: 1,
        workers,
        cache: None,
    };
    let wasm = link_dform(module, exports, kit, profile, &split(4))?.wasm;
    if link_dform(module, exports, kit, profile, &split(1))?.wasm != wasm {
        return Err("the module links to different bytes on 1 and 4 workers".into());
    }
    let out = run_calls(module, exports, calls, &release.wasm)?;
    let apart = run_calls(module, exports, calls, &wasm)?;
    // A trap's message names code offsets, which differ between the builds.
    let kind = |o: &Outcome| match o {
        Outcome::Stopped(stop) => Outcome::Stopped(variant(stop.clone())),
        o => o.clone(),
    };
    if !out.iter().map(kind).eq(apart.iter().map(kind)) {
        return Err(format!(
            "the release build reached {out:?}, the build of one body per object {apart:?}"
        )
        .into());
    }
    Ok(out)
}

fn run_calls(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    wasm: &[u8],
) -> Result<Vec<Outcome>, Box<dyn Error>> {
    let mut hc = Hc::new(wasm)?;
    let export_ids: BTreeMap<Identity, u32> = exports.iter().cloned().zip(0..).collect();
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let id = export_ids[&module.identity(f.instance)];
        let outcome = hc.invoke(id, &call.args, &s.results, call.limit)?;
        if matches!(outcome, Outcome::Stopped(_)) {
            hc = Hc::new(wasm)?;
        }
        out.push(outcome);
    }
    Ok(out)
}
