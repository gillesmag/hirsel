//! `--dform`: the V2 D path (W3, P5) against Eval through the compute ABI's
//! `hc_*` exports. An entry takes its argument words as its wire input and
//! returns its result words; a module the path refuses names its owning lane.
use super::exec::{CallSpec, MAP_KEY_HI, MAP_KEY_LO, Outcome};
use hirsel_core_contained::wasmtime::{
    Engine, Instance, Memory, Module as WasmModule, Store, TypedFunc,
};
use hirsel_core_driver::compute::{ComputeKit, ComputeProfile, link_dform};
use hirsel_core_eval as eval;
use hirsel_core_ir::{Identity, Module as IrModule, Ty};
use std::{collections::BTreeMap, error::Error};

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
    let wasm = link_dform(module, exports, kit, profile)?;
    let mut hc = Hc::new(&wasm)?;
    let export_ids: BTreeMap<Identity, u32> = exports.iter().cloned().zip(0..).collect();
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let id = export_ids[&module.identity(f.instance)];
        let outcome = hc.invoke(id, &call.args, &s.results, call.limit)?;
        if matches!(outcome, Outcome::Stopped(_)) {
            hc = Hc::new(&wasm)?;
        }
        out.push(outcome);
    }
    Ok(out)
}
