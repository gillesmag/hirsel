//! Tree-enumerated pure packages, AWFY benchmarks, and LangArena tasks for wasm32 parity.
use super::corpora::{CorpusReport, DEFAULT_PROFILE, Exclusions, Filter, profile_for};
use super::exec::{ExpectedOutcome, ParityEnv, SourceCall, run_source_batch};
use hirsel_config_schema::pkg_v1;
use hirsel_core_driver::{CheckRequest, compute::ComputeProfile};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

// ---------------------------------------------------------------------------
// Corpus 4: Pure authority:[] packages under core/programs/*
// ---------------------------------------------------------------------------
fn has_empty_authority(pkg: &pkg_v1::Package) -> bool {
    pkg.foreign.is_none()
        && pkg.dependencies.iter().all(|(_, dep)| match dep {
            pkg_v1::Dependency::Toolchain { authority, .. }
            | pkg_v1::Dependency::Path { authority, .. }
            | pkg_v1::Dependency::Published { authority, .. } => authority.is_empty(),
            pkg_v1::Dependency::Inherit => false,
        })
        && pkg
            .tests
            .as_ref()
            .is_some_and(|t| t.grants.is_empty() && !t.sources.is_empty())
}

fn find_test_functions(source: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = source.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "@test" {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().is_empty() {
                j += 1;
            }
            if j < lines.len() {
                let mut sig = String::new();
                let mut k = j;
                while k < lines.len() {
                    sig.push_str(lines[k]);
                    sig.push(' ');
                    if lines[k].contains('{') {
                        break;
                    }
                    k += 1;
                }
                if let Some(after_fn) = sig.split("fn ").nth(1) {
                    if let Some(name) = after_fn.split('(').next() {
                        let before_brace = sig.split('{').next().unwrap_or("");
                        let waits = before_brace.contains(" waits");
                        out.push((name.trim().to_owned(), waits));
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn strip_test_annotations(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        if line.trim() != "@test" {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

pub fn run_packages(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "packages".into(),
        ..Default::default()
    };
    let programs_dir = env.checkout.join("core/programs");
    let libraries = env.checkout.join("core");
    let mut pkg_dirs: Vec<(String, PathBuf, pkg_v1::Package)> = Vec::new();
    for entry in fs::read_dir(&programs_dir)? {
        let dir = entry?.path();
        let manifest_path = dir.join("hirsel.hcfg");
        if !manifest_path.is_file() {
            continue;
        }
        hirsel_core_eval::validate::install();
        let manifest = hirsel_config_schema::read_file::<pkg_v1::Package>(&manifest_path)?;
        if has_empty_authority(&manifest) {
            let name = dir.file_name().unwrap().to_string_lossy().to_string();
            pkg_dirs.push((name, dir, manifest));
        }
    }
    pkg_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (ord, (pkg_dir_name, dir, manifest)) in pkg_dirs.iter().enumerate() {
        if !filter.matches(pkg_dir_name, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.packages.get(pkg_dir_name) {
            report.excluded += 1;
            report
                .excluded_items
                .push((pkg_dir_name.clone(), reason.to_string()));
            continue;
        }

        // A package that fails to resolve or check is one failing item; the sweep goes on.
        let temp = tempfile::tempdir()?;
        let (request, pkg_id, roots, calls, profile) = match prepare_package(
            &libraries,
            pkg_dir_name,
            dir,
            manifest,
            exclusions,
            temp.path(),
            &mut report.excluded_items,
        ) {
            Ok(Some(batch)) => batch,
            Ok(None) => {
                report.excluded += 1;
                report.excluded_items.push((
                    pkg_dir_name.clone(),
                    "all @test functions excluded as non-pure".into(),
                ));
                continue;
            }
            Err(err) => {
                report.executed += 1;
                report.failed += 1;
                report.failures.push(format!("{pkg_dir_name}: {err}"));
                if !filter.keep_going {
                    break;
                }
                continue;
            }
        };

        report.executed += 1;
        match run_source_batch(env, request, &pkg_id, &roots, &calls, profile) {
            Ok(fails) if fails.is_empty() => report.passed += 1,
            Ok(fails) => {
                report.failed += 1;
                for f in fails {
                    report.failures.push(format!("{}: {}", f.label, f.detail));
                }
            }
            Err(err) => {
                report.failed += 1;
                report.failures.push(format!("{pkg_dir_name}: {err}"));
            }
        }
        if !filter.keep_going && report.failed > 0 {
            break;
        }
    }
    Ok(report)
}

/// One package's check request and its scalar `@test` wrappers; `None` when every test is
/// excluded.
#[allow(clippy::type_complexity)]
fn prepare_package(
    libraries: &Path,
    pkg_dir_name: &str,
    dir: &Path,
    manifest: &pkg_v1::Package,
    exclusions: &Exclusions,
    temp: &Path,
    excluded_items: &mut Vec<(String, String)>,
) -> Result<
    Option<(
        CheckRequest,
        PackageId,
        Vec<DefPath>,
        Vec<SourceCall>,
        ComputeProfile,
    )>,
    Box<dyn Error>,
> {
    // core/programs is the toolchain workspace: its members are the toolchain packages.
    let workspace = Workspace::discover(dir)?
        .ok_or("missing workspace")?
        .with_library_root(Some(libraries));
    let selected = workspace.selected()?.clone();
    let store = PackageSources::new(None)?;
    let resolution =
        Resolution::resolve(workspace, store, false).map_err(|e| format!("resolve: {e}"))?;
    let mut pkg_dir = resolution.package_dir(
        &selected,
        true,
        hirsel_core_driver::installation::installed_packages,
    )?;

    // Collect all @test functions per module from test sources and append thin scalar wrappers.
    let mut roots = Vec::new();
    let mut calls = Vec::new();
    let mut wrappers_by_module: BTreeMap<Vec<String>, String> = BTreeMap::new();
    let pkg_id = pkg_dir.package.package.clone();
    let root_limit = manifest
        .tests
        .as_ref()
        .and_then(|t| t.root_limit)
        .unwrap_or(64 << 20);

    for src in &mut pkg_dir.package.sources {
        let is_test = src.captured.as_ref().is_some_and(|c| c.test);
        if !is_test {
            continue;
        }
        let text = String::from_utf8(src.read()?.to_vec())?;
        let tests = find_test_functions(&text);
        let stripped = strip_test_annotations(&text);
        if let Some(cap) = &mut src.captured {
            cap.bytes = stripped.into_bytes().into();
            cap.test = false;
        }
        for (fn_name, waits) in tests {
            let key = format!("{pkg_dir_name}:{fn_name}");
            if waits {
                excluded_items.push((
                    key,
                    "async waits @test function (requires host scheduler/capabilities)".into(),
                ));
                continue;
            }
            if let Some(reason) = exclusions.packages.get(&key) {
                excluded_items.push((key, reason.to_string()));
                continue;
            }
            let wrapper_name = format!("__parity_{fn_name}");
            let buf = wrappers_by_module.entry(src.modules.clone()).or_default();
            writeln!(
                buf,
                "\npub fn {wrapper_name}() -> u64 {{\n    match {fn_name}() {{\n        Ok(()) => 0,\n        Error(_) => 1,\n    }}\n}}"
            )?;
            let mod_path = src.modules.join("/");
            let def = DefPath::from_full(&format!(
                "{}@{}/{mod_path}/{wrapper_name}",
                pkg_id.name, pkg_id.version
            ))
            .unwrap();
            roots.push(def.clone());
            calls.push(SourceCall {
                label: key,
                export: def,
                args: vec![],
                limit: root_limit,
                expected: Some(ExpectedOutcome::Returned(vec![0])),
            });
        }
    }

    if roots.is_empty() {
        return Ok(None);
    }

    for (modules, code) in wrappers_by_module {
        let fname = format!("__parity_{}.hirsel", modules.join("_"));
        let path = temp.join(&fname);
        fs::write(&path, &code)?;
        pkg_dir.package.sources.push(ModuleSource {
            package_path: None,
            file: path,
            modules,
            signatures: false,
            foreign: None,
            captured: Some(CapturedSource {
                bytes: code.into_bytes().into(),
                name: Some(fname),
                on_disk: true,
                test: false,
            }),
        });
    }

    let mut request = CheckRequest::from_app(pkg_dir, Some(&libraries), &temp.join("store"))?;
    request.entry = None;

    let profile = profile_for(root_limit);
    Ok(Some((request, pkg_id, roots, calls, profile)))
}

// ---------------------------------------------------------------------------
// Corpus 5a: All 14 AWFY benchmarks (bench/awfy/hirsel)
// ---------------------------------------------------------------------------
fn awfy_json_fixture() -> String {
    // Deterministic JSON matching bench/awfy/hirsel/json_parse.hirsel::verify_object:
    // top-level object with "head" object and "operations" array of length 156.
    let mut s = String::from(
        r#"{"head":{"version":"1.0","nested":{"ok":true,"empty":null,"n":-12.5}},"operations":["#,
    );
    for i in 0..156 {
        if i > 0 {
            s.push(',');
        }
        write!(
            s,
            r#"{{"id":{i},"kind":"op","flags":[true,false,null],"label":"item_{i}"}}"#
        )
        .unwrap();
    }
    s.push_str("]}");
    s
}

pub fn run_awfy(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "awfy".into(),
        ..Default::default()
    };
    let awfy_dir = env.checkout.join("bench/awfy/hirsel");
    let harness_src = fs::read_to_string(awfy_dir.join("harness.hirsel"))?;
    // Enumerate workload names directly from harness.hirsel's `if name == "..."`.
    let mut names = Vec::new();
    for line in harness_src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("if name == \"") {
            if let Some(name) = rest.split('"').next() {
                names.push(name.to_owned());
            }
        }
    }
    if names.len() != 14 {
        return Err(format!(
            "expected 14 AWFY benchmarks in harness.hirsel, found {}",
            names.len()
        )
        .into());
    }

    let json_input = awfy_json_fixture();
    let mut wrapper = String::from(
        "// Auto-generated pure parity wrappers calling each harness workload with verified checksum inputs.\n",
    );
    let mut selected = Vec::new();
    for (ord, name) in names.iter().enumerate() {
        if !filter.matches(name, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.awfy.get(name) {
            report.excluded += 1;
            report
                .excluded_items
                .push((name.clone(), reason.to_string()));
            continue;
        }
        let (inner, input): (u64, String) = match name.as_str() {
            "CD" => (2, "CD".into()),
            "Bounce" => (1, "50,50".into()),
            "DeltaBlue" => (1, "DeltaBlue".into()),
            "Havlak" => (1, "Havlak".into()),
            "Json" => (1, json_input.clone()),
            "List" => (1, "15,15".into()),
            "Mandelbrot" => (1, "Mandelbrot".into()),
            "NBody" => (1, "NBody".into()),
            "Permute" => (1, "6,6".into()),
            "Queens" => (1, "88888888".into()),
            "Richards" => (1, "10000,10000".into()),
            "Sieve" => (1, "5000,5000".into()),
            "Storage" => (1, "7,7".into()),
            "Towers" => (1, "13,13".into()),
            other => return Err(format!("unconfigured AWFY workload {other}").into()),
        };
        let lower = name.to_lowercase();
        let fn_name = format!("__awfy_{lower}");
        let escaped_input = serde_json::to_string(&input)?;
        // Hirsel gap: compute admission refuses `harness.run`'s call through the
        // `Entry` its `entry(name)` picks ("unresolved indirect call"), so each
        // wrapper calls its workload's `run_<name>` directly.
        writeln!(
            wrapper,
            "pub fn {fn_name}() -> u64 {{\n    match harness.run_{lower}({inner}, {escaped_input}) {{\n        Ok(true) => 1,\n        Ok(false) => 0,\n        Error(_) => 2,\n    }}\n}}"
        )?;
        selected.push((name.clone(), fn_name));
    }
    if selected.is_empty() {
        return Ok(report);
    }

    let temp = tempfile::tempdir()?;
    let libraries = env.checkout.join("core");
    let mut sources: Vec<ModuleSource> = Vec::new();
    for entry in fs::read_dir(&awfy_dir)? {
        let p = entry?.path();
        if p.extension().is_some_and(|e| e == "hirsel") {
            let stem = p.file_stem().unwrap().to_string_lossy().to_string();
            if stem == "harness" {
                let mut src = fs::read_to_string(&p)?;
                // The wrappers call each workload, `run_<name>`.
                src = src.replace("\nfn run_", "\npub fn run_");
                let out_p = temp.path().join("harness.hirsel");
                fs::write(&out_p, src)?;
                sources.push(ModuleSource {
                    package_path: None,
                    file: out_p,
                    modules: vec!["harness".into()],
                    signatures: false,
                    foreign: None,
                    captured: None,
                });
            } else {
                sources.push(ModuleSource {
                    package_path: None,
                    file: p,
                    modules: vec![stem],
                    signatures: false,
                    foreign: None,
                    captured: None,
                });
            }
        }
    }
    let wrapper_file = temp.path().join("parity_awfy.hirsel");
    fs::write(&wrapper_file, &wrapper)?;
    sources.push(ModuleSource {
        package_path: None,
        file: wrapper_file,
        modules: vec!["parity_awfy".into()],
        signatures: false,
        foreign: None,
        captured: None,
    });

    let pkg_id = PackageId::v1("awfy");
    let mut request = CheckRequest::libraries(&libraries, &temp.path().join("store"))?;
    request.inputs.packages.push(PackageManifest {
        namespace: None,
        package: pkg_id.clone(),
        dependencies: vec![
            hirsel_core_driver::package("core"),
            hirsel_core_driver::package("std"),
        ],
        sources,
        toolchain: false,
    });

    let roots: Vec<DefPath> = selected
        .iter()
        .map(|(_, f)| DefPath::from_full(&format!("awfy@1/parity_awfy/{f}")).unwrap())
        .collect();
    let calls: Vec<SourceCall> = selected
        .iter()
        .map(|(name, f)| SourceCall {
            label: format!("awfy:{name}"),
            export: DefPath::from_full(&format!("awfy@1/parity_awfy/{f}")).unwrap(),
            args: vec![],
            limit: 64 << 20,
            expected: Some(ExpectedOutcome::Returned(vec![1])),
        })
        .collect();

    report.executed = selected.len();
    match run_source_batch(env, request, &pkg_id, &roots, &calls, DEFAULT_PROFILE) {
        Ok(fails) => {
            report.failed = fails.len();
            report.passed = selected.len() - fails.len();
            for f in fails {
                report.failures.push(format!("{}: {}", f.label, f.detail));
            }
        }
        Err(err) => {
            report.failed = selected.len();
            report.failures.push(format!("awfy: {err}"));
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Corpus 5b: Pure core/langarena tasks (enumerated from core/langarena/rust/test.js)
// ---------------------------------------------------------------------------
#[derive(Deserialize)]
struct ArenaTask {
    name: String,
    checksum: u32,
    iterations: u64,
    #[serde(default)]
    warmup_iterations: Option<u64>,
}

fn langarena_module_for(name: &str) -> Result<&'static str, Box<dyn Error>> {
    let group = name.split("::").next().unwrap_or("");
    let task = name.split("::").nth(1).unwrap_or("");
    Ok(match group {
        "Binarytrees" => "binarytrees",
        "Brainfuck" => "brainfuck",
        "Matmul" => "matmul",
        "Base64" => "base64",
        "Json" => "json",
        "Template" => "template",
        "Sort" => "sort",
        "Graph" => "graph",
        "Hash" => "hash",
        "Calculator" => "calculator",
        "Maze" => "maze",
        "CLBG" => "clbg",
        "Compress" => "compress",
        "Distance" => "distance",
        "Etc" => match task {
            "Sieve" => "sieve",
            "TextRaytracer" => "text_raytracer",
            "NeuralNet" => "neural_net",
            "CacheSimulation" => "cache_simulation",
            "GameOfLife" => "game_of_life",
            "Words" => "words",
            _ => return Err(format!("unknown LangArena Etc task {name}").into()),
        },
        _ => return Err(format!("unknown LangArena group {name}").into()),
    })
}

pub fn run_langarena(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "langarena".into(),
        ..Default::default()
    };
    let arena_dir = env.checkout.join("core/langarena");
    let raw_json = fs::read_to_string(arena_dir.join("rust/test.js"))?;
    let rows: Vec<serde_json::Value> = serde_json::from_str(&raw_json)?;

    // Group selected tasks by module so each module builds one compact .wasm + native binary.
    let mut by_module: BTreeMap<String, Vec<(ArenaTask, String)>> = BTreeMap::new();
    for (ord, row_val) in rows.into_iter().enumerate() {
        let task: ArenaTask = serde_json::from_value(row_val.clone())?;
        if !filter.matches(&task.name, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.langarena.get(&task.name) {
            report.excluded += 1;
            report.excluded_items.push((task.name, reason.to_string()));
            continue;
        }
        let module = langarena_module_for(&task.name)?.to_owned();
        let row_json = serde_json::to_string(&vec![row_val])?;
        by_module.entry(module).or_default().push((task, row_json));
    }

    let libraries = env.checkout.join("core");
    for (module, tasks) in by_module {
        let temp = tempfile::tempdir()?;
        let mut wrapper = String::new();
        let mut roots = Vec::new();
        let mut calls = Vec::new();
        for (idx, (task, row_json)) in tasks.iter().enumerate() {
            let warmup = task.warmup_iterations.unwrap_or_else(|| {
                let n = ((task.iterations as f64) * 0.2) as u64;
                n.max(1)
            });
            let fn_name = format!("__arena_{module}_{idx}");
            let escaped_json = serde_json::to_string(row_json)?;
            let escaped_name = serde_json::to_string(&task.name)?;
            writeln!(
                wrapper,
                "pub fn {fn_name}() -> u64 {{\n\
                 \x20   let settings = result.unwrap(helper.read_settings({escaped_json}, {escaped_name}))\n\
                 \x20   let checksum = result.unwrap({module}.dispatch(settings, {escaped_name}, {warmup}, {}))\n\
                 \x20   int.widen(checksum)\n\
                 }}",
                task.iterations
            )?;
            let def = DefPath::from_full(&format!("langarena@1/parity_arena/{fn_name}")).unwrap();
            roots.push(def.clone());
            calls.push(SourceCall {
                label: format!("langarena:{}", task.name),
                export: def,
                args: vec![],
                limit: 64 << 20,
                expected: Some(ExpectedOutcome::Returned(vec![u64::from(task.checksum)])),
            });
        }

        let mut sources = Vec::new();
        for entry in fs::read_dir(&arena_dir)? {
            let p = entry?.path();
            if p.extension().is_some_and(|e| e == "hirsel") {
                let stem = p.file_stem().unwrap().to_string_lossy().to_string();
                if stem == "helper" || stem == "harness" || stem == module {
                    sources.push(ModuleSource {
                        package_path: None,
                        file: p,
                        modules: vec![stem],
                        signatures: false,
                        foreign: None,
                        captured: None,
                    });
                }
            }
        }
        let wrapper_file = temp.path().join("parity_arena.hirsel");
        fs::write(&wrapper_file, &wrapper)?;
        sources.push(ModuleSource {
            package_path: None,
            file: wrapper_file,
            modules: vec!["parity_arena".into()],
            signatures: false,
            foreign: None,
            captured: None,
        });

        let pkg_id = PackageId::v1("langarena");
        let mut request = CheckRequest::libraries(&libraries, &temp.path().join("store"))?;
        request.inputs.packages.push(PackageManifest {
            namespace: None,
            package: pkg_id.clone(),
            dependencies: vec![
                hirsel_core_driver::package("core"),
                hirsel_core_driver::package("std"),
            ],
            sources,
            toolchain: false,
        });

        report.executed += tasks.len();
        match run_source_batch(env, request, &pkg_id, &roots, &calls, DEFAULT_PROFILE) {
            Ok(fails) => {
                report.failed += fails.len();
                report.passed += tasks.len() - fails.len();
                for f in fails {
                    report.failures.push(format!("{}: {}", f.label, f.detail));
                }
            }
            Err(err) => {
                report.failed += tasks.len();
                report.failures.push(format!("langarena/{module}: {err}"));
            }
        }
        if !filter.keep_going && report.failed > 0 {
            break;
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Corpus 6: G4's call-heavy UI-frame microbenchmark (examples/wasm_compute/frame.hirsel)
// ---------------------------------------------------------------------------
/// Frames per run: enough calls (about 1,500 a frame) to time, few enough for
/// the evaluator.
const FRAMES: u64 = 64;

pub fn run_frame(env: &ParityEnv) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "frame".into(),
        enumerated: 1,
        executed: 1,
        ..Default::default()
    };
    let file = env
        .checkout
        .join("crates/hirsel-core-driver/examples/wasm_compute/frame.hirsel");
    let temp = tempfile::tempdir()?;
    let pkg_id = PackageId::v1("frame");
    let mut request =
        CheckRequest::libraries(&env.checkout.join("core"), &temp.path().join("store"))?;
    request.inputs.packages.push(PackageManifest {
        namespace: None,
        package: pkg_id.clone(),
        dependencies: vec![hirsel_core_driver::package("core")],
        sources: vec![ModuleSource {
            package_path: None,
            file,
            modules: vec!["frame".into()],
            signatures: false,
            foreign: None,
            captured: None,
        }],
        toolchain: false,
    });
    let bench = DefPath::from_full("frame@1/frame/bench").unwrap();
    let calls = [SourceCall {
        label: format!("frame:bench({FRAMES})"),
        export: bench.clone(),
        args: vec![FRAMES],
        limit: 1 << 20,
        expected: None,
    }];
    match run_source_batch(env, request, &pkg_id, &[bench], &calls, DEFAULT_PROFILE) {
        Ok(fails) => {
            report.failed = fails.len();
            report.passed = 1 - fails.len();
            for f in fails {
                report.failures.push(format!("{}: {}", f.label, f.detail));
            }
        }
        Err(err) => {
            report.failed = 1;
            report.failures.push(format!("frame: {err}"));
        }
    }
    Ok(report)
}
