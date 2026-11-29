use super::{CheckRequest, DefPath, Driver, Meter};
use hirsel_core_contained::wasmtime::{Engine, Instance, Memory, Module, Store, TypedFunc};
use hirsel_core_eval::{Outcome, run_revisions};
use hirsel_core_ids::hex;
use hirsel_core_ir::Identity;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{error::Error, fs, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
struct Fixtures {
    cases: Vec<Fixture>,
    expected: Vec<Value>,
}

#[derive(Deserialize)]
struct Fixture {
    entry: String,
    input: String,
    limits: Option<Limits>,
}

#[derive(Default, Deserialize)]
struct Limits {
    bytes: Option<String>,
    steps: Option<String>,
}

struct Guest {
    store: Store<()>,
    memory: Memory,
    base: usize,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
}

impl Guest {
    fn new(module: &Module) -> Result<Self> {
        let mut store = Store::new(module.engine(), ());
        let instance = Instance::new(&mut store, module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("missing memory")?;
        let base = instance
            .get_typed_func::<(), u32>(&mut store, "hc_control")?
            .call(&mut store, ())? as usize;
        Ok(Self {
            memory,
            base,
            begin: instance.get_typed_func(&mut store, "hc_begin")?,
            run: instance.get_typed_func(&mut store, "hc_run")?,
            detail: instance.get_typed_func(&mut store, "hc_detail")?,
            release: instance.get_typed_func(&mut store, "hc_release")?,
            store,
        })
    }

    fn span(&self, offset: u32, len: u32) -> Result<&[u8]> {
        let start = offset as usize;
        let end = start.checked_add(len as usize).ok_or("span overflow")?;
        self.memory
            .data(&self.store)
            .get(start..end)
            .ok_or_else(|| "invalid Wasm span".into())
    }

    fn control(&self) -> Result<[u32; 8]> {
        let words = self.span(self.base.try_into()?, 32)?;
        Ok(std::array::from_fn(|i| {
            u32::from_le_bytes(words[4 * i..4 * i + 4].try_into().unwrap())
        }))
    }

    fn causes(&mut self, refused: bool) -> Result<Vec<Value>> {
        let mut causes = Vec::new();
        loop {
            let status = self
                .detail
                .call(&mut self.store, causes.len().try_into()?)?;
            match status {
                6 => return Ok(causes),
                0 => (),
                other => return Err(format!("unexpected detail status {other}").into()),
            }
            let [_, _, _, _, offset, 32, kind, site] = self.control()? else {
                return Err("invalid diagnostic record size".into());
            };
            let record = self.span(offset, 32)?;
            let a = u64::from_le_bytes(record[8..16].try_into()?);
            let b = u64::from_le_bytes(record[16..24].try_into()?);
            let cause = match (refused, kind) {
                (true, 16..=23) => {
                    let names = [
                        "Truncated",
                        "Invalid",
                        "Utf8",
                        "Duplicate",
                        "Trailing",
                        "Schema",
                        "Value",
                        "CountOverflow",
                    ];
                    json!({"kind":names[(kind - 16) as usize],"offset":a.to_string()})
                }
                (false, 2) => json!({"kind":"Bounds","site":site}),
                (false, 3) => json!({"kind":"Division","site":site}),
                (false, 7) => {
                    json!({"kind":"Capacity","site":site,"requested":a.to_string(),"available":b.to_string()})
                }
                (false, 8) => json!({"kind":"OutOfTime","site":site,"steps":a.to_string()}),
                _ => return Err(format!("unexpected detail kind {kind}").into()),
            };
            causes.push(cause);
        }
    }

    fn invoke(
        &mut self,
        id: u32,
        test: &Fixture,
        [key_lo, key_hi]: [u64; 2],
    ) -> Result<(Value, bool)> {
        let data = hex::decode(&test.input).ok_or("invalid fixture bytes")?;
        let default = Limits::default();
        let limits = test.limits.as_ref().unwrap_or(&default);
        let bytes = limits.bytes.as_deref().unwrap_or("33554432").parse()?;
        let steps = limits.steps.as_deref().unwrap_or("20000000").parse()?;
        assert_eq!(
            self.begin.call(
                &mut self.store,
                (id, data.len().try_into()?, bytes, steps, key_lo, key_hi)
            )?,
            0
        );
        let [1, 1, offset, size, 0, 0, 0, 0] = self.control()? else {
            return Err("invalid staged control record".into());
        };
        assert_eq!(size as usize, data.len());
        self.memory.write(&mut self.store, offset as usize, &data)?;
        let outcome = match self.run.call(&mut self.store, ())? {
            0 => {
                let [1, 2, 0, 0, at, n, 0, 0] = self.control()? else {
                    return Err("invalid returned control record".into());
                };
                json!({"tag":"Returned","value":hex::encode(self.span(at, n)?)})
            }
            1 => {
                let [error] = self
                    .causes(true)?
                    .try_into()
                    .map_err(|_| "expected one codec refusal")?;
                json!({"tag":"Refused","error":error})
            }
            2 => json!({"tag":"Failed","causes":self.causes(false)?}),
            3 => {
                assert_eq!(self.control()?, [1, 4, 0, 0, 0, 0, 32, 0]);
                return Ok((json!({"tag":"Stopped","reason":"HostMemory"}), true));
            }
            other => return Err(format!("unexpected call status {other}").into()),
        };
        assert_eq!(self.release.call(&mut self.store, ())?, 0);
        assert_eq!(self.control()?, [1, 0, 0, 0, 0, 0, 0, 0]);
        Ok((outcome, false))
    }
}

pub(super) fn check(checkout: &Path, artifact: &Path, fixtures: &Path) -> Result<()> {
    let binary = fs::read(artifact)?;
    let section: Value =
        serde_json::from_slice(hirsel_core_contained::compile::compute_descriptor(&binary)?)?;
    let entries = section["descriptor"]["entries"]
        .as_array()
        .ok_or("missing entry descriptors")?;
    let Fixtures { cases, expected } = serde_json::from_slice(&fs::read(fixtures)?)?;
    let count = cases.len();
    assert_eq!(count, expected.len());
    assert!(count > 0);
    let module = Module::new(&Engine::default(), &binary)?;
    let mut instance = Guest::new(&module)?;
    let keys: &[[u64; 2]] = if section["descriptor"]["mapKey"] == true {
        &[
            [0x0706050403020100, 0x0f0e0d0c0b0a0908],
            [0x9ed2f60a25c83e41, 0x50a63da73b6c1234],
        ]
    } else {
        &[[0, 0]]
    };
    for &key in keys {
        for (case, expected) in cases.iter().zip(&expected) {
            let name = &case.entry;
            let (namespace, function) = name.split_once('.').ok_or("invalid fixture entry")?;
            let entry = entries
                .iter()
                .find(|entry| entry["path"] == json!([namespace, function]))
                .ok_or_else(|| format!("missing {name}"))?;
            let id = entry["id"].as_u64().ok_or("missing entry ID")?;
            let (actual, retired) = instance.invoke(id.try_into()?, case, key)?;
            assert_eq!(&actual, expected, "{name}");
            if retired {
                instance = Guest::new(&module)?;
            }
        }
    }
    let lock: toml::Value = fs::read_to_string(checkout.join("Cargo.lock"))?.parse()?;
    let version = lock["package"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|p| p["name"].as_str() == Some("wasmtime"))
        })
        .and_then(|package| package["version"].as_str())
        .ok_or("missing Wasmtime lock version")?;
    println!(
        "{}",
        json!({"engine":"Wasmtime","version":version,"fixtureCount":count,"invocations":count*keys.len()})
    );
    Ok(())
}

pub(super) fn eval(libraries: &Path, path: &str, expected: u64) -> Result<()> {
    let work = tempfile::tempdir()?;
    let mut request = CheckRequest::program(
        &libraries.join("programs/wasm_laws"),
        libraries,
        &work.path().join("store"),
    )?;
    request.entry = None;
    let root = DefPath::from_full(path).ok_or("expected a full fixture path")?;
    let identity = Identity::plain(root);
    let product =
        Driver::new(hirsel_compiler_id::IDENTITY).check(request, &mut Meter::new(false))?;
    let units = product
        .units([identity.clone()], 8192)
        .map_err(|e| e.to_string())?;
    let (module, entry) = hirsel_core_materialize::join(&units.modules()?, &identity)?;
    let revisions = units
        .revisions()
        .ok_or("incomplete Eval code revisions")?
        .into_iter()
        .map(|(id, revision)| (id.digest(), revision))
        .collect();
    let result = run_revisions(&module, entry, &[], 64 << 20, &revisions);
    if result.outcome != Outcome::Returned(vec![expected]) {
        return Err(format!("Eval matrix returned {:?}", result.outcome).into());
    }
    println!("Eval checked {expected} common fixtures");
    Ok(())
}
