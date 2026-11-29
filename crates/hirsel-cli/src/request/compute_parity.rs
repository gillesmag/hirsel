use super::{Error, WIRE_BYTES, Workspace, build_wasm, installed, kit, prepare};
use hirsel_cli_args::{ComputeParityOption, Request};
use hirsel_core_contained::{
    compute_run::{Guest, Outcome as WasmOutcome},
    wasmtime::{Engine, Module, Trap},
};
use hirsel_core_driver::{Driver, Meter, NativeOptions, host::HOST_TARGET, installation::Flavour};
use hirsel_core_ids::{DefPath, hex};
use hirsel_pkg::package_lock::Mode;
use hirsel_test_runner::test_run::Runner;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Seek, Write},
    path::Path,
};

const BYTES: u64 = 32 * 1024 * 1024;
const STEPS: u64 = 20_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    export: String,
    input: String,
}

struct Case {
    export: DefPath,
    input: Vec<u8>,
}

impl Case {
    fn new(export: DefPath, input: &str) -> Result<Self, Error> {
        if input.len() > 2 * WIRE_BYTES as usize {
            return Err(format!("{export}: input exceeds the {WIRE_BYTES}-byte wire limit").into());
        }
        let input =
            hex::decode(input).ok_or_else(|| format!("{export}: input must be hex bytes"))?;
        Ok(Self { export, input })
    }
}

fn definition(input: &str) -> Result<DefPath, Error> {
    crate::definition_path::parse(input)
        .ok_or_else(|| crate::definition_path::refusal(input, []).into())
}

fn cases(options: Vec<ComputeParityOption>) -> Result<Vec<Case>, Error> {
    let mut exports = BTreeSet::new();
    let mut inputs = Vec::new();
    let mut file = None;
    for option in options {
        match option {
            ComputeParityOption::ComputeExport(path) => {
                if !exports.insert(definition(&path)?) {
                    return Err(format!("duplicate compute export {path}").into());
                }
            }
            ComputeParityOption::ComputeInput(input) => inputs.push(input),
            ComputeParityOption::ComputeInputs(path) => file = Some(path),
        }
    }
    if let Some(path) = file {
        if !inputs.is_empty() {
            return Err("compute parity accepts either --input or --inputs".into());
        }
        let entries: Vec<Input> = serde_json::from_reader(fs::File::open(&path)?)
            .map_err(|error| format!("{path}: {error}"))?;
        let mut cases = Vec::with_capacity(entries.len());
        let mut included = BTreeSet::new();
        for Input { export, input } in entries {
            let export = definition(&export)?;
            if !exports.is_empty() && !exports.contains(&export) {
                return Err(format!("{path}: {export} is outside the selected exports").into());
            }
            included.insert(export.clone());
            cases.push(Case::new(export, &input)?);
        }
        if let Some(missing) = exports.difference(&included).next() {
            return Err(format!("{path}: {missing} has no inputs").into());
        }
        if cases.is_empty() {
            return Err(format!("{path}: expected at least one compute input").into());
        }
        return Ok(cases);
    }
    if exports.is_empty() || inputs.is_empty() {
        return Err("compute parity requires --export and --input, or --inputs FILE".into());
    }
    let mut cases = Vec::new();
    for export in exports {
        for input in &inputs {
            cases.push(Case::new(export.clone(), input)?);
        }
    }
    Ok(cases)
}

pub(in super::super) fn parity(request: Request<ComputeParityOption>) -> Result<i32, Error> {
    let cases = cases(request.options)?;
    let roots: Vec<_> = cases
        .iter()
        .map(|case| case.export.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let dir = Path::new(request.positional.as_deref().unwrap_or("."));
    let installed = installed()?;
    let (mut request, package, pending_lock) = prepare(
        dir,
        Workspace::discover(dir)?,
        None,
        None,
        None,
        Mode::Update,
        false,
    )?;
    request.capture_sources()?;
    if let Some((lock, workspace)) = pending_lock {
        lock.commit(&workspace)?;
    }
    let scratch = tempfile::tempdir()?;
    let target = HOST_TARGET.triple();
    let runtime = installed
        .runtime(target, Flavour::PLAIN)
        .ok_or_else(|| format!("installation has no native runtime for {target}"))?;
    let link = super::super::toolchain::link(None, Some(&installed), target, dir)?;
    let mut options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        target.into(),
        runtime,
        link,
        scratch.path().join("compute"),
    );
    options.cas.clone_from(&request.store);
    use hirsel_core_ir::release_recipe::GrantKind;
    options.grant_mask = (1 << GrantKind::Stdin as u8) | (1 << GrantKind::Stdout as u8);
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let (descriptor, wasm) = build_wasm(
        &mut driver,
        request.clone(),
        &package,
        &roots,
        &kit(&installed)?,
        &mut meter,
    )?;
    let native = driver.compile_compute_native(
        request,
        &package,
        &descriptor.exports,
        &options,
        &mut meter,
    )?;
    let module = Module::new(&Engine::default(), &wasm)?;
    let mut guest = Guest::new(&module)?;
    let ids: BTreeMap<_, _> = descriptor
        .exports
        .into_iter()
        .enumerate()
        .map(|(id, export)| (export.definition, id))
        .collect();
    let mut failures = 0;
    for (index, Case { export, input }) in cases.iter().enumerate() {
        let id = ids[export].try_into()?;
        let host = native_call(&native.executable, id, input)
            .map_err(|error| format!("{export} input {} native: {error}", index + 1))?;
        let wasm = guest
            .invoke(id, input, BYTES, STEPS, [0, 0])
            .map_err(|error| format!("{export} input {} Wasm32: {error}", index + 1))?;
        if matches!(&wasm, WasmOutcome::HostMemory | WasmOutcome::EngineTrap(_)) {
            guest = Guest::new(&module)?;
        }
        let wasm = match wasm {
            WasmOutcome::Returned(bytes) => Outcome::Value(bytes),
            WasmOutcome::Refused(error) => Outcome::Refusal(error.kind, error.a),
            WasmOutcome::Failed(causes) => {
                Outcome::Trap(causes.into_iter().map(|cause| cause.kind).collect())
            }
            WasmOutcome::WireLimit => Outcome::WireLimit,
            WasmOutcome::HostMemory => Outcome::HostMemory,
            WasmOutcome::EngineTrap(trap) => Outcome::EngineTrap(trap),
        };
        if let Some(difference) = difference(&host, &wasm) {
            eprintln!("{export} input {}: {difference}", index + 1);
            failures += 1;
        }
    }
    if failures == 0 {
        println!("{} calls agree on native and Wasm32", cases.len());
    }
    Ok(i32::from(failures != 0))
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Value(Vec<u8>),
    Refusal(u32, u64),
    Trap(Vec<u32>),
    WireLimit,
    HostMemory,
    EngineTrap(Trap),
}

fn native_call(executable: &Path, id: u32, bytes: &[u8]) -> Result<Outcome, Error> {
    let mut input = tempfile::tempfile()?;
    input.write_all(&id.to_le_bytes())?;
    for value in [u64::from(WIRE_BYTES), BYTES, STEPS] {
        input.write_all(&value.to_le_bytes())?;
    }
    input.write_all(bytes)?;
    input.rewind()?;
    let output = Runner::Native
        .test_command(executable)
        .stdin(input)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let (status, body) = output.stdout.split_first_chunk().ok_or("missing outcome")?;
    let status = u32::from_le_bytes(*status);
    match status {
        0 => Ok(Outcome::Value(body.to_vec())),
        2 if !body.is_empty() && body.len().is_multiple_of(4) => Ok(Outcome::Trap(
            body.as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .collect(),
        )),
        5 if body.is_empty() => Ok(Outcome::WireLimit),
        16..=23 => Ok(Outcome::Refusal(
            status,
            u64::from_le_bytes(body.try_into()?),
        )),
        _ => Err(format!("invalid native compute outcome {status}").into()),
    }
}

fn difference(native: &Outcome, wasm: &Outcome) -> Option<String> {
    if let (Outcome::Value(native), Outcome::Value(wasm)) = (native, wasm) {
        if let Some(at) = native.iter().zip(wasm).position(|(a, b)| a != b) {
            return Some(format!(
                "result byte {at} differs (native {:02x}, Wasm32 {:02x})",
                native[at], wasm[at],
            ));
        }
        return (native.len() != wasm.len()).then(|| {
            format!(
                "result length differs at byte {} (native {}, Wasm32 {})",
                native.len().min(wasm.len()),
                native.len(),
                wasm.len(),
            )
        });
    }
    (native != wasm).then(|| {
        format!(
            "outcome differs (native {}, Wasm32 {})",
            describe(native),
            describe(wasm),
        )
    })
}

fn describe(outcome: &Outcome) -> String {
    const REFUSALS: &[&str] = &[
        "Truncated",
        "Invalid",
        "Utf8",
        "Duplicate",
        "Trailing",
        "Schema",
        "Value",
        "CountOverflow",
    ];
    const TRAPS: &[&str] = &[
        "Overflow",
        "Bounds",
        "Division",
        "Unwrap",
        "Fail",
        "Cancelled",
        "Capacity",
        "OutOfTime",
        "Stack",
    ];
    match outcome {
        Outcome::Value(bytes) => format!("value ({} bytes)", bytes.len()),
        Outcome::Refusal(kind, at) => {
            format!("refusal {} at byte {at}", REFUSALS[(*kind - 16) as usize])
        }
        Outcome::Trap(kinds) => format!(
            "trap {}",
            kinds
                .iter()
                .map(|&kind| TRAPS
                    .get(kind.wrapping_sub(1) as usize)
                    .copied()
                    .unwrap_or("Unknown"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Outcome::WireLimit => "refusal WireLimit".into(),
        Outcome::HostMemory => "stop HostMemory".into(),
        Outcome::EngineTrap(trap) => format!("engine trap {trap}"),
    }
}
