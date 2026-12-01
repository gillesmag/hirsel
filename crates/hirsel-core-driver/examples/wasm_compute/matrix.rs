use super::{CheckRequest, DefPath, Driver, Meter};
use hirsel_core_contained::{
    compute_run::{Guest, Outcome},
    wasmtime::{Engine, Module},
};
use hirsel_core_eval::{Outcome as EvalOutcome, run_revisions};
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
    /// The machine this open, step or view runs on.
    machine: Option<String>,
    input: String,
    limits: Option<Limits>,
}

#[derive(Default, Deserialize)]
struct Limits {
    bytes: Option<String>,
    steps: Option<String>,
}

fn outcome_json(outcome: Outcome) -> Result<(Value, bool)> {
    let value = match outcome {
        Outcome::Returned(bytes) => json!({"tag":"Returned","value":hex::encode(&bytes)}),
        Outcome::Refused(cause) => {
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
            let kind = names[(cause.kind - 16) as usize];
            json!({"tag":"Refused","error":{"kind":kind,"offset":cause.a.to_string()}})
        }
        Outcome::Failed(causes) => {
            let causes = causes.iter().map(|c| Ok(match c.kind {
                2 => json!({"kind":"Bounds","site":c.site}),
                3 => json!({"kind":"Division","site":c.site}),
                7 => json!({"kind":"Capacity","site":c.site,"requested":c.a.to_string(),"available":c.b.to_string()}),
                8 => json!({"kind":"OutOfTime","site":c.site,"steps":c.a.to_string()}),
                other => return Err(format!("unexpected detail kind {other}")),
            })).collect::<std::result::Result<Vec<_>, _>>()?;
            json!({"tag":"Failed","causes":causes})
        }
        Outcome::HostMemory => return Ok((json!({"tag":"Stopped","reason":"HostMemory"}), true)),
        other => return Err(format!("unexpected call outcome {other:?}").into()),
    };
    Ok((value, false))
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
        let mut machines = std::collections::BTreeMap::new();
        for (case, expected) in cases.iter().zip(&expected) {
            let name = &case.entry;
            let (namespace, function) = name.split_once('.').ok_or("invalid fixture entry")?;
            let entry = entries
                .iter()
                .find(|entry| entry["path"] == json!([namespace, function]))
                .ok_or_else(|| format!("missing {name}"))?;
            let id = entry["id"].as_u64().ok_or("missing entry ID")?;
            let limits = case.limits.as_ref();
            let bytes = limits
                .and_then(|l| l.bytes.as_deref())
                .unwrap_or("33554432")
                .parse()?;
            let steps = limits
                .and_then(|l| l.steps.as_deref())
                .unwrap_or("20000000")
                .parse()?;
            let input = hex::decode(&case.input).ok_or("invalid fixture bytes")?;
            let guest = match &case.machine {
                Some(machine) => {
                    if !machines.contains_key(machine) {
                        machines.insert(machine, Guest::new(&module)?);
                    }
                    machines.get_mut(machine).unwrap()
                }
                None => &mut instance,
            };
            let (actual, retired) =
                outcome_json(guest.invoke(id.try_into()?, &input, bytes, steps, key)?)?;
            assert_eq!(&actual, expected, "{name}");
            if retired && case.machine.is_none() {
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
    if result.outcome != EvalOutcome::Returned(vec![expected]) {
        return Err(format!("Eval matrix returned {:?}", result.outcome).into());
    }
    println!("Eval checked {expected} common fixtures");
    Ok(())
}
