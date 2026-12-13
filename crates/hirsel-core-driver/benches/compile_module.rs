//! Slice 0 of the compile_module design: wall time of one guest compiled to
//! keep, split by stage, against the same guest evaluated once on the flat
//! pure executor. It is a measurement, not a test, and builds only with the
//! `comptime-g1` feature:
//!
//! ```text
//! COMPILE_MODULE_HIRSEL=<installed toolchain>/bin/hirsel \
//!     cargo bench -p hirsel-core-driver --profile release --features comptime-g1 \
//!     --bench compile_module
//! ```
//!
//! The guest is `compile_module_plan.hirsel`, a CI plan for one event. One
//! process measures:
//!
//! - `evaluate`: the guest's `tick` run once on the flat executor under the
//!   validation hooks' unit-work schedule, its preparation and run timed apart.
//! - `compile`: `COMPILE_MODULE_WARM` (default 10) plus one calls of
//!   `compile_module` → admission → `code.load` through one designation and one
//!   loader pool. Call 0 is cold: the designation's first worker, scratch and
//!   seat. Each call submits a different salt, so every call builds, stores,
//!   admits and loads a new module. The worker's `Meter` stages arrive through
//!   `HIRSEL_MODULE_METRICS`; `spawn` is the host's `compile_module` time less
//!   the worker's own, so it holds process start, exit and the host's module store.
//!
//! `COMPILE_MODULE_ROOT` names the checkout whose `core` the evaluate arm checks
//! (default: this crate's workspace). `COMPILE_MODULE=<file>` writes the rows as JSON.
use hirsel_core_driver::{CheckRequest, Driver, ExportSelection, Meter, package};
use hirsel_core_ids::{ContentHash, DefPath};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const GUEST: &str = include_str!("compile_module_plan.hirsel");
const STEPS: u64 = 50_000_000;

fn stages(meter: &Meter) -> serde_json::Value {
    meter
        .result
        .stages
        .iter()
        .map(|s| (s.name.to_owned(), serde_json::json!(s.nanoseconds as u64)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn ms(ns: u64) -> String {
    format!("{:.3} ms", ns as f64 / 1e6)
}

/// Check the guest as package `p`, run `tick` once, and return its row and pinned type.
fn evaluate(root: &Path, dir: &Path) -> (serde_json::Value, (ContentHash, String)) {
    let mut request = CheckRequest::libraries(&root.join("core"), &dir.join("store")).unwrap();
    let file = dir.join("p.hirsel");
    std::fs::write(&file, GUEST).unwrap();
    request
        .inputs
        .packages
        .push(hirsel_core_resolve::PackageManifest {
            comptime: Default::default(),
            namespace: None,
            package: package("p"),
            sources: vec![hirsel_core_resolve::ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file,
                modules: vec!["p".into()],
                signatures: false,
            }],
            dependencies: vec![package("core")],
            toolchain: false,
        });
    let path = DefPath::from_full("p@1/p/tick").unwrap();
    let selection = ExportSelection::plain(path.clone());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_pack_exports(
            request,
            std::slice::from_ref(&selection),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let export = &product.pack_exports[&selection];
    let (signature, spelling) = (export.signature, export.spelling.clone().unwrap());
    let identity = hirsel_core_ir::Identity::plain(path);
    let units = product
        .units(
            [identity.clone()],
            hirsel_core_driver::InstanceLimit::fixed(1 << 20),
        )
        .unwrap();
    let modules = units.modules().unwrap();
    let (module, entry) = hirsel_core_materialize::join(&modules, &identity).unwrap();

    let mut meter = Meter::new(false);
    let prepared = hirsel_core_eval::PureModule::new(&module);
    meter.finish("evaluate/prepare");
    let run = hirsel_core_eval::run_pure(
        &prepared,
        entry,
        &[7],
        hirsel_core_eval::PureInput {
            activations: 64,
            instructions: STEPS,
            steps: Some(STEPS + 1),
            map_hash_key: Some([0; 16]),
            unit_work: true,
            ..Default::default()
        },
    );
    meter.finish("evaluate/run");
    let hirsel_core_eval::Outcome::Returned(value) = &run.outcome else {
        panic!("{:?} {:?}", run.outcome, run.chain);
    };
    let row = serde_json::json!({
        "value": value,
        "steps": run.steps,
        "instructions": run.instructions,
        "stages": stages(&meter),
    });
    (row, (signature, spelling))
}

fn text(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// The template package `foo.bar/bot` as an archive, packed by the toolchain.
fn archive(hirsel: &Path, dir: &Path) -> Vec<u8> {
    let bot = dir.join("bot");
    std::fs::create_dir(&bot).unwrap();
    std::fs::write(bot.join("bot.hirsel"), "pub fn tick(m: u64) -> u64 { m }").unwrap();
    std::fs::write(
        bot.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "foo.bar/bot", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("bot.hirsel", "bot")], dependencies: [])"#,
    )
    .unwrap();
    let pack = std::process::Command::new(hirsel)
        .current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .args([
            "pack",
            "bot",
            "--output",
            "bot.hpkg",
            "--package-store",
            "packages",
        ])
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "{}",
        String::from_utf8_lossy(&pack.stderr)
    );
    std::fs::read(dir.join("bot.hpkg")).unwrap()
}

fn compile(
    hirsel: &Path,
    dir: &Path,
    (signature, spelling): (ContentHash, String),
    calls: usize,
) -> serde_json::Value {
    let archive = archive(hirsel, dir);
    let settings = hirsel_compiler::GrantSettings::read(None, &[], 2 << 30).unwrap();
    let designation = hirsel_compiler::grant::Designation::new(hirsel.to_owned(), settings);
    let loader = hirsel_pack::start(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PURE,
        64 << 20,
        32 << 20,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    ))
    .unwrap();
    let metrics = dir.join("worker-metrics.json");
    let mut rows = vec![];
    for call in 0..calls {
        let mut input = signature.0.to_vec();
        text(&mut input, &spelling);
        text(&mut input, "bot");
        text(&mut input, "tick");
        input.extend_from_slice(&1u64.to_le_bytes());
        text(&mut input, "bot.hirsel");
        text(
            &mut input,
            &GUEST.replace("e.salt\n", &format!("e.salt ^ {call}\n")),
        );
        input.extend_from_slice(&archive);
        let _ = std::fs::remove_file(&metrics);

        let mut meter = Meter::new(false);
        let (status, reply) = designation.compile_module(&input, &AtomicBool::new(false));
        meter.finish("compile_module");
        assert_eq!(status, 0, "{}", String::from_utf8_lossy(&reply));
        let key = ContentHash(reply[..32].try_into().unwrap());
        let digest = ContentHash(reply[32..64].try_into().unwrap());
        let entry = ContentHash(reply[64..96].try_into().unwrap());
        let mut bytes = Vec::new();
        designation
            .admitted_module(key, digest)
            .unwrap()
            .expect("the designation stored its module")
            .read_to_end(&mut bytes)
            .unwrap();
        loader.admit_module(&bytes).unwrap();
        meter.finish("admit_module");
        let code = loader
            .load_by_key(&key, &entry, &signature, false, true)
            .unwrap();
        meter.finish("code.load");
        drop(code);

        let worker: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&metrics).unwrap()).unwrap();
        let worker: serde_json::Map<_, _> = worker["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["name"].as_str().unwrap().to_owned(),
                    s["nanoseconds"].clone(),
                )
            })
            .collect();
        let inside: u64 = worker.values().map(|n| n.as_u64().unwrap()).sum();
        let host = stages(&meter);
        let spawn = host["compile_module"].as_u64().unwrap() - inside;
        eprintln!(
            "compile {call}: compile_module {} (worker {}, spawn {}), admit {}, load {}, module {} B",
            ms(host["compile_module"].as_u64().unwrap()),
            ms(inside),
            ms(spawn),
            ms(host["admit_module"].as_u64().unwrap()),
            ms(host["code.load"].as_u64().unwrap()),
            bytes.len(),
        );
        rows.push(serde_json::json!({
            "call": call,
            "module_bytes": bytes.len(),
            "host": host,
            "spawn": spawn,
            "worker": worker,
        }));
    }
    rows.into()
}

fn main() {
    let calls = 1 + std::env::var("COMPILE_MODULE_WARM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10usize);
    let root = std::env::var_os("COMPILE_MODULE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let hirsel = PathBuf::from(
        std::env::var_os("COMPILE_MODULE_HIRSEL").expect("COMPILE_MODULE_HIRSEL names hirsel"),
    );
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: no other thread exists yet; the designation's workers inherit it.
    unsafe {
        std::env::set_var(
            hirsel_compiler::grant::module::METRICS,
            dir.path().join("worker-metrics.json"),
        )
    };
    let (evaluated, pin) = evaluate(&root, dir.path());
    eprintln!(
        "evaluate: {} steps, {} IR, prepare {}, run {}",
        evaluated["steps"],
        evaluated["instructions"],
        ms(evaluated["stages"]["evaluate/prepare"].as_u64().unwrap()),
        ms(evaluated["stages"]["evaluate/run"].as_u64().unwrap()),
    );
    let compiled = compile(&hirsel, dir.path(), pin, calls);
    if let Some(out) = std::env::var_os("COMPILE_MODULE") {
        let rows = serde_json::json!({ "evaluate": evaluated, "compile": compiled });
        std::fs::write(out, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }
}
