//! Tree-enumerated pure corpora for the wasm32 parity sweep.
use super::exec::{
    CallSpec, Outcome, ParityEnv, SourceCall, cause_code, describe_outcome, run_eval, run_native,
    run_source_batch, run_wasm_module,
};
use hirsel_core_driver::{CheckRequest, compute::ComputeProfile};
use hirsel_core_eval as eval;
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_ir::{FuncId, Identity, Param, text};
use hirsel_core_resolve::{CorpusManifest, ModuleSource, PackageManifest};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Why an item is out of the sweep and which area lifts it; both are required.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusion {
    pub reason: String,
    pub owner: String,
}

impl std::fmt::Display for Exclusion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (owner {})", self.reason, self.owner)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusions {
    pub core_ir: BTreeMap<String, Exclusion>,
    pub front_cases: BTreeMap<String, Exclusion>,
    pub std_laws: BTreeMap<String, Exclusion>,
    pub packages: BTreeMap<String, Exclusion>,
    pub awfy: BTreeMap<String, Exclusion>,
    pub langarena: BTreeMap<String, Exclusion>,
}

impl Exclusions {
    /// Refuse an entry with an empty reason or owner.
    pub fn check(&self) -> Result<(), String> {
        for (corpus, entries) in [
            ("core_ir", &self.core_ir),
            ("front_cases", &self.front_cases),
            ("std_laws", &self.std_laws),
            ("packages", &self.packages),
            ("awfy", &self.awfy),
            ("langarena", &self.langarena),
        ] {
            for (key, entry) in entries {
                if entry.reason.trim().is_empty() || entry.owner.trim().is_empty() {
                    return Err(format!(
                        "exclusion {corpus}/{key} needs a reason and an owner"
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CorpusReport {
    pub corpus: String,
    pub enumerated: usize,
    pub executed: usize,
    pub passed: usize,
    pub failed: usize,
    pub excluded: usize,
    pub failures: Vec<String>,
    pub excluded_items: Vec<(String, String)>,
    /// `--dform`: executed items the D path refused whole, by owning lane.
    pub refused: BTreeMap<String, usize>,
}

impl CorpusReport {
    /// One executed item's failures; under `--dform` a refusal counts for its owner.
    pub(super) fn record(&mut self, fails: Vec<String>) {
        if fails.is_empty() {
            self.passed += 1;
        } else if let [one] = fails.as_slice()
            && let Some(owner) = super::dform::refusal_owner(one)
        {
            *self.refused.entry(owner.to_owned()).or_default() += 1;
            self.failures.push(one.clone());
        } else {
            self.failed += 1;
            self.failures.extend(fails);
        }
    }
}

/// `shard_index` is 1-based, as in `full-tests --shard I/N`.
pub struct Filter {
    pub substr: Option<String>,
    pub shard_index: usize,
    pub shard_total: usize,
    pub keep_going: bool,
}

impl Filter {
    pub fn matches(&self, key: &str, ordinal: usize) -> bool {
        if let Some(sub) = &self.substr {
            if !key.contains(sub.as_str()) {
                return false;
            }
        }
        ordinal % self.shard_total == self.shard_index - 1
    }
}

pub const DEFAULT_PROFILE: ComputeProfile = ComputeProfile {
    memory_pages: 1024, // 64 MiB
    stack_bytes: 512 * 1024,
    cleanup_bytes: 32 * 1024,
};

/// Linear memory for a batch whose largest byte budget is `limit`: the budget the evaluator
/// and native enforce, plus the fixed extents compute admission reserves (machine stack,
/// value stack, cleanup), and never less than DEFAULT_PROFILE. A wasm32 HostMemory stop
/// inside that budget is a disagreement, not a sizing artefact.
pub fn profile_for(limit: u64) -> ComputeProfile {
    let extents = u64::from(hirsel_core_contained::compile::C_STACK_BYTES)
        + u64::from(DEFAULT_PROFILE.stack_bytes)
        + u64::from(DEFAULT_PROFILE.cleanup_bytes);
    let pages = limit
        .saturating_add(extents)
        .div_ceil(65536)
        .clamp(u64::from(DEFAULT_PROFILE.memory_pages), 65536);
    ComputeProfile {
        memory_pages: pages as u32,
        ..DEFAULT_PROFILE
    }
}

// ---------------------------------------------------------------------------
// Corpus 1: crates/hirsel-core-ir/samples/*.core
// ---------------------------------------------------------------------------
pub fn run_core_ir(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "core_ir".into(),
        ..Default::default()
    };
    let dir = env.checkout.join("crates/hirsel-core-ir/samples");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "core"))
        .collect();
    files.sort();

    for (ord, path) in files.iter().enumerate() {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !filter.matches(&name, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.core_ir.get(&name) {
            report.excluded += 1;
            report.excluded_items.push((name, reason.to_string()));
            continue;
        }
        let source = fs::read_to_string(path)?;
        let module = text::parse(&source)
            .map_err(|e| format!("{name}: parse line {}: {}", e.line, e.message))?;

        let mut calls = Vec::new();
        let mut export_funcs = BTreeSet::new();
        for line in source.lines() {
            let Some(rest) = line.strip_prefix("; run") else {
                continue;
            };
            let Some((head, run)) = rest.split_once(':') else {
                continue;
            };
            let head_trimmed = head.trim();
            // Skip constant/budget/refuse/args directive lines (not plain pure runs).
            if head_trimmed.starts_with("constant")
                || head_trimmed.starts_with("budget")
                || head_trimmed.contains("refuse")
                || head_trimmed.contains("args")
            {
                continue;
            }
            let limit: u64 = if let Some(n) = head_trimmed.strip_prefix("limit") {
                n.trim().parse().unwrap_or(1_000_000)
            } else {
                1_000_000
            };
            let run = run.split(';').next().unwrap().trim();
            let Some((call_str, _expected)) = run.split_once("->") else {
                continue;
            };
            let Some((f_str, args_str)) = call_str.trim().trim_end_matches(')').split_once('(')
            else {
                continue;
            };
            let f_idx: u32 = f_str.trim_start_matches('f').parse()?;
            let func = FuncId(f_idx);
            let sig = &module.signatures[module.functions[func.index()].signature.index()];
            if sig.dest.is_some() || sig.has_vectors() {
                continue;
            }
            let fn_key = format!("{name}:f{f_idx}");
            if let Some(reason) = exclusions.core_ir.get(&fn_key) {
                report.excluded_items.push((fn_key, reason.to_string()));
                continue;
            }
            let mut scalar_ok = true;
            let mut args = Vec::new();
            for (a, p) in args_str
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .zip(&sig.params)
            {
                match p {
                    Param::Value(t) => args.push(eval::scalar(*t, a.trim())),
                    Param::Address { .. } => scalar_ok = false,
                }
            }
            if !scalar_ok {
                continue;
            }
            export_funcs.insert(func);
            calls.push(CallSpec {
                label: format!("{name}:{call_str}"),
                func,
                args,
                limit,
            });
        }
        if calls.is_empty() {
            report.excluded += 1;
            report.excluded_items.push((
                name,
                "no plain pure `; run:` rows (directive-only sample)".into(),
            ));
            continue;
        }
        report.executed += 1;
        if let Some(file) = &env.classify {
            let problems = super::classify::record(file, &name, &module, &calls, None)?;
            if problems.is_empty() {
                report.passed += 1;
            } else {
                report.failed += 1;
                report.failures.extend(problems);
            }
            continue;
        }
        let exports: Vec<Identity> = export_funcs
            .iter()
            .map(|&f| module.identity(module.functions[f.index()].instance))
            .collect();
        if env.dform {
            let eval_out = super::dform::run_eval_observed(&module, &calls);
            let fails = match super::dform::run_dform_module(
                &module,
                &exports,
                &calls,
                &env.kit,
                DEFAULT_PROFILE,
            ) {
                Ok(out) => calls
                    .iter()
                    .zip(eval_out)
                    .zip(out)
                    .filter(|((_, e), d)| e != d)
                    .map(|((call, e), d)| {
                        format!(
                            "{}: eval {}, dform {}",
                            call.label,
                            e.describe(),
                            d.describe()
                        )
                    })
                    .collect(),
                Err(error) => vec![format!("{name}: dform error: {error}")],
            };
            report.record(fails);
            if !filter.keep_going && report.failed > 0 {
                break;
            }
            continue;
        }
        let eval_out = run_eval(&module, &calls);
        let native_res = run_native(&module, &calls, &env.runtime_archive, &env.cc);
        let wasm_res = run_wasm_module(&module, &exports, &calls, &env.kit, DEFAULT_PROFILE);

        match (native_res, wasm_res) {
            (Ok(native_out), Ok(wasm_out)) => {
                let mut file_ok = true;
                for ((call, e), (n, w)) in calls
                    .iter()
                    .zip(eval_out)
                    .zip(native_out.into_iter().zip(wasm_out))
                {
                    if e != n || e != w {
                        file_ok = false;
                        report.failures.push(format!(
                            "{}: eval {}, native {}, wasm32 {}",
                            call.label,
                            describe_outcome(&e),
                            describe_outcome(&n),
                            describe_outcome(&w)
                        ));
                    }
                }
                if file_ok {
                    report.passed += 1;
                } else {
                    report.failed += 1;
                }
            }
            (Err(ne), _) => {
                report.failed += 1;
                report.failures.push(format!("{name}: native error: {ne}"));
            }
            (_, Err(we)) => {
                report.failed += 1;
                report.failures.push(format!("{name}: wasm32 error: {we}"));
            }
        }
        if !filter.keep_going && report.failed > 0 {
            break;
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Corpus 2: core/front/cases/**/*.hirsel
// ---------------------------------------------------------------------------
fn collect_hirsel_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_hirsel_recursive(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "hirsel") {
            out.push(path);
        }
    }
    Ok(())
}

fn parse_expect_outcome(want: &str) -> Option<Outcome> {
    let want = want.split("//").next().unwrap().trim();
    if let Some(rest) = want.strip_prefix("fail ") {
        let kinds = rest
            .split(',')
            .map(|k| k.trim().split_whitespace().next().unwrap_or(""))
            .filter(|k| !k.is_empty())
            .map(cause_code)
            .collect();
        return Some(Outcome::Failed(kinds));
    }
    if want.starts_with("stop ") || want.starts_with("fault ") {
        return None;
    }
    let token = want.split_whitespace().next()?;
    let word = match token {
        "true" => 1u64,
        "false" => 0u64,
        "()" => return Some(Outcome::Returned(vec![])),
        _ => {
            if let Ok(v) = token.parse::<u64>() {
                v
            } else if let Ok(v) = token.parse::<i64>() {
                v as u64
            } else if let Ok(v) = token.parse::<f64>() {
                v.to_bits()
            } else {
                return None;
            }
        }
    };
    Some(Outcome::Returned(vec![word]))
}

pub(super) fn parse_scalar_arg_str(s: &str) -> Option<u64> {
    let s = s.trim();
    match s {
        "true" => Some(1),
        "false" => Some(0),
        _ if s.starts_with("0x") || s.starts_with("0X") => u64::from_str_radix(&s[2..], 16).ok(),
        _ if s.starts_with("-0x") || s.starts_with("-0X") => {
            i64::from_str_radix(&s[3..], 16).ok().map(|v| (-v) as u64)
        }
        _ => s
            .parse::<u64>()
            .ok()
            .or_else(|| s.parse::<i64>().ok().map(|v| v as u64))
            .or_else(|| s.parse::<f64>().ok().map(|v| v.to_bits())),
    }
}

pub(super) fn make_fn_pub(source: &str, name: &str) -> String {
    let mut out = String::with_capacity(source.len() + 64);
    let needle = format!("fn {name}(");
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with(&needle) && !trimmed.starts_with("pub ") {
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str("pub ");
            out.push_str(trimmed);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

pub fn run_front_cases(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "front_cases".into(),
        ..Default::default()
    };
    let root = env.checkout.join("core/front/cases");
    let mut files = Vec::new();
    collect_hirsel_recursive(&root, &mut files)?;
    files.sort();

    let mut runnable = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path)?;
        if text.lines().any(|l| l.starts_with("// expect: run ")) {
            runnable.push((path, text));
        }
    }

    for (ord, (path, orig_source)) in runnable.iter().enumerate() {
        let rel = path.strip_prefix(&root)?.to_string_lossy().to_string();
        if !filter.matches(&rel, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.front_cases.get(&rel) {
            report.excluded += 1;
            report.excluded_items.push((rel, reason.to_string()));
            continue;
        }
        // front-6 is the 5373 lane's, which changes its lowering.
        if env.dform && rel.contains("callable-mut-reset") {
            report.excluded += 1;
            report
                .excluded_items
                .push((rel, "front-6: the 5373 lane's".into()));
            continue;
        }
        if orig_source.lines().any(|l| l == "// library: runner") {
            report.excluded += 1;
            report.excluded_items.push((
                rel,
                "depends on runner/store host runtime library (not pure)".into(),
            ));
            continue;
        }
        // A case that expects a refusal does not build as a whole program on any engine, and
        // one with a source fixture is a package the sweep's single-module build does not hold.
        let shape = if orig_source
            .lines()
            .any(|l| l.starts_with("// expect: refuse "))
        {
            Some("expects a refusal, so no engine builds the whole case")
        } else if orig_source.lines().any(|l| l.starts_with("// fixture: ")) {
            Some("names a `// fixture:` package the single-module build does not hold")
        } else {
            None
        };
        if let Some(reason) = shape {
            report.excluded += 1;
            report.excluded_items.push((rel, reason.into()));
            continue;
        }
        let mut names = BTreeSet::new();
        let mut parsed_calls = Vec::new();
        let mut non_scalar = false;
        let mut waits = 0usize;
        let mut excluded_lines = 0usize;
        for line in orig_source
            .lines()
            .filter_map(|l| l.strip_prefix("// expect: run "))
        {
            let Some((call_str, _want)) = line.split_once(" = ") else {
                continue;
            };
            let Some((fn_name, args_str)) = call_str
                .trim()
                .strip_suffix(')')
                .and_then(|s| s.split_once('('))
            else {
                continue;
            };
            // As for std laws: a `waits` function is not a closed synchronous compute export.
            if is_waits_fn(orig_source, fn_name.trim()) {
                waits += 1;
                continue;
            }
            // An excluded run line is keyed `case:function`, so the case's other lines still run.
            let fn_key = format!("{rel}:{}", fn_name.trim());
            if let Some(reason) = exclusions.front_cases.get(&fn_key) {
                report
                    .excluded_items
                    .push((format!("{rel}:{}", call_str.trim()), reason.to_string()));
                excluded_lines += 1;
                continue;
            }
            let mut args = Vec::new();
            for a in args_str.split(',').filter(|a| !a.trim().is_empty()) {
                match parse_scalar_arg_str(a) {
                    Some(v) => args.push(v),
                    None => {
                        non_scalar = true;
                        break;
                    }
                }
            }
            if non_scalar {
                break;
            }
            names.insert(fn_name.trim().to_owned());
            parsed_calls.push((call_str.trim().to_owned(), fn_name.trim().to_owned(), args));
        }
        if non_scalar || names.is_empty() {
            let reason = if non_scalar || waits + excluded_lines == 0 {
                "takes host capability or non-scalar argument in expect: run".into()
            } else if excluded_lines == 0 {
                format!("all {waits} run line(s) call a `waits` function")
            } else {
                format!(
                    "every run line is excluded ({excluded_lines}) or calls a `waits` function ({waits})"
                )
            };
            report.excluded += 1;
            report.excluded_items.push((rel, reason));
            continue;
        }

        let mut source = orig_source.clone();
        for name in &names {
            source = make_fn_pub(&source, name);
        }

        let uses_std = orig_source.lines().any(|l| l == "// library: std");
        let (_temp, request, app_pkg_id) = app_request(env, &source, uses_std)?;
        let calls: Vec<SourceCall> = parsed_calls
            .into_iter()
            .map(|(call_str, fn_name, args)| SourceCall {
                label: format!("{rel}:{call_str}"),
                export: DefPath::from_full(&format!("app@1/main/{fn_name}")).unwrap(),
                args,
                limit: 1_000_000,
                expected: None,
            })
            .collect();

        report.executed += 1;
        if env.dform {
            // The D path refuses a module whole, so a case is one item.
            let fails = match run_source_batch(
                env,
                request,
                &app_pkg_id,
                &calls
                    .iter()
                    .map(|c| c.export.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>(),
                &calls,
                DEFAULT_PROFILE,
            ) {
                Ok(fails) => fails
                    .into_iter()
                    .map(|f| format!("{}: {}", f.label, f.detail))
                    .collect(),
                Err(error) => vec![format!("{rel}: {error}")],
            };
            report.record(fails);
            if !filter.keep_going && report.failed > 0 {
                break;
            }
            continue;
        }
        let fails = run_isolating(env, &request, &app_pkg_id, &calls);
        if fails.is_empty() {
            report.passed += 1;
        } else {
            report.failed += 1;
            report.failures.extend(fails);
        }
        if !filter.keep_going && report.failed > 0 {
            break;
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Corpus 3: Pure std@1 laws (core/std/tests/*.hirsel)
// ---------------------------------------------------------------------------
/// One `main` module of package `app` holding `source`, over core (and std when it uses it).
pub(super) fn app_request(
    env: &ParityEnv,
    source: &str,
    uses_std: bool,
) -> Result<(tempfile::TempDir, CheckRequest, PackageId), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let core_dir = env.checkout.join("core/core");
    let std_dir = env.checkout.join("core/std");
    let app_file = temp.path().join("main.hirsel");
    fs::write(&app_file, source)?;
    let mut deps = vec![hirsel_core_driver::package("core")];
    let mut packages = vec![PackageManifest::directory(
        &core_dir,
        hirsel_core_driver::package("core"),
        true,
    )?];
    packages.push(PackageManifest::mapped(
        &std_dir,
        hirsel_core_driver::package("std"),
        hirsel_config_schema::std_sources(&std_dir)?,
        false,
        vec![hirsel_core_driver::package("core")],
    ));
    if uses_std {
        deps.push(hirsel_core_driver::package("std"));
    }
    let app_pkg_id = hirsel_core_driver::package("app");
    packages.push(PackageManifest {
        namespace: None,
        package: app_pkg_id.clone(),
        dependencies: deps,
        sources: vec![ModuleSource {
            package_path: None,
            file: app_file,
            modules: vec!["main".into()],
            signatures: false,
            foreign: None,
            captured: None,
        }],
        toolchain: false,
    });
    let request = CheckRequest {
        inputs: CorpusManifest {
            core: hirsel_core_driver::package("core"),
            packages,
        },
        store: temp.path().join("store"),
        library: hirsel_core_driver::LibraryInput::Sources,
        entry: None,
        manifest: None,
    };
    Ok((temp, request, app_pkg_id))
}

fn is_waits_fn(source: &str, name: &str) -> bool {
    let needle = format!("fn {name}(");
    for line in source.lines() {
        if let Some(idx) = line.find(&needle) {
            let after = &line[idx..];
            if let Some(brace) = after.find('{') {
                if after[..brace].contains("waits") {
                    return true;
                }
            } else if after.contains("waits") {
                return true;
            }
        }
    }
    false
}

pub fn run_std_laws(
    env: &ParityEnv,
    exclusions: &Exclusions,
    filter: &Filter,
) -> Result<CorpusReport, Box<dyn Error>> {
    let mut report = CorpusReport {
        corpus: "std_laws".into(),
        ..Default::default()
    };
    let libraries = env.checkout.join("core");
    let tests_dir = libraries.join("std/tests");
    let mut files: Vec<PathBuf> = fs::read_dir(&tests_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "hirsel"))
        .collect();
    files.sort();

    for (ord, path) in files.iter().enumerate() {
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        if !filter.matches(&stem, ord) {
            continue;
        }
        report.enumerated += 1;
        if let Some(reason) = exclusions.std_laws.get(&stem) {
            report.excluded += 1;
            report.excluded_items.push((stem, reason.to_string()));
            continue;
        }
        let mut source = fs::read_to_string(path)?;
        if source
            .lines()
            .any(|l| l.starts_with("// test-backend: evaluator"))
        {
            report.excluded += 1;
            report.excluded_items.push((
                stem,
                "declared // test-backend: evaluator (evaluator-only memory-misuse law)".into(),
            ));
            continue;
        }
        let first_line = source.lines().next().unwrap_or("");
        let test_of = first_line
            .strip_prefix("// test-of: std.")
            .map(str::trim)
            .map(str::to_owned);

        let mut pure_cases = Vec::new();
        let mut impure_count = 0usize;
        let mut pending_host = false;
        let mut pending_schedule = false;
        let mut pending_stdout = false;
        let mut pending_stderr = false;
        let mut pending_native_only = false;
        let mut pending_argv = false;
        let mut pending_limit = 64u64 << 20;

        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("// host:") {
                pending_host = true;
            } else if trimmed.starts_with("// schedule:") {
                pending_schedule = true;
            } else if trimmed.starts_with("// expect: stdout ") {
                pending_stdout = true;
            } else if trimmed.starts_with("// expect: stderr ") {
                pending_stderr = true;
            } else if trimmed.starts_with("// test-native-only:") {
                pending_native_only = true;
            } else if trimmed.starts_with("// test-argv:") {
                pending_argv = true;
            } else if let Some(n) = trimmed.strip_prefix("// test-limit: ") {
                if let Ok(v) = n.trim().parse::<u64>() {
                    pending_limit = v;
                }
            } else if let Some(rest) = trimmed
                .strip_prefix("// expect: run ")
                .or_else(|| trimmed.strip_prefix("// expect: reference run "))
            {
                let is_ref = trimmed.starts_with("// expect: reference run ");
                let (call_str, want) = rest.split_once(" = ").unwrap_or((rest, ""));
                let call_str = call_str.trim();
                let fn_name = call_str.split('(').next().unwrap_or("").trim();
                let is_pure = !is_ref
                    && call_str.ends_with("()")
                    && !pending_host
                    && !pending_schedule
                    && !pending_stdout
                    && !pending_stderr
                    && !pending_native_only
                    && !pending_argv
                    && !want.starts_with("fault ")
                    && !want.starts_with("stop ")
                    && !is_waits_fn(&source, fn_name);
                if is_pure {
                    let fn_key = format!("{stem}:{fn_name}");
                    if let Some(reason) = exclusions.std_laws.get(&fn_key) {
                        report.excluded_items.push((fn_key, reason.to_string()));
                    } else {
                        pure_cases.push((
                            fn_name.to_owned(),
                            pending_limit,
                            parse_expect_outcome(want),
                        ));
                    }
                } else {
                    impure_count += 1;
                }
                pending_host = false;
                pending_schedule = false;
                pending_stdout = false;
                pending_stderr = false;
                pending_native_only = false;
                pending_argv = false;
                pending_limit = 64u64 << 20;
            }
        }

        if pure_cases.is_empty() {
            report.excluded += 1;
            report.excluded_items.push((
                stem,
                format!("all {impure_count} contract(s) require host capabilities, waits, schedules, or native-only hooks"),
            ));
            continue;
        }

        if source.starts_with("// test-vectors\n") {
            let generator = tests_dir.join("vectors").join(&stem).join("generate.py");
            let output = Command::new("python3").arg(&generator).output()?;
            if !output.status.success() {
                report.failed += 1;
                report.failures.push(format!(
                    "{stem}: vector generator failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
                continue;
            }
            source.push('\n');
            source.push_str(&String::from_utf8(output.stdout)?);
        }

        let unique_names: BTreeSet<String> = pure_cases.iter().map(|(n, _, _)| n.clone()).collect();
        for name in &unique_names {
            source = make_fn_pub(&source, name);
        }

        let temp = tempfile::tempdir()?;
        let mut request = CheckRequest::libraries(&libraries, &temp.path().join("store"))?;
        let std_pkg = request
            .inputs
            .packages
            .iter_mut()
            .find(|p| p.package.name == "std")
            .unwrap();
        let std_pkg_id = std_pkg.package.clone();
        let mod_name = if let Some(target_mod) = test_of {
            let existing = std_pkg
                .sources
                .iter_mut()
                .find(|s| s.modules == vec![target_mod.clone()])
                .ok_or_else(|| format!("{stem}: missing std.{target_mod} for test-of"))?;
            let orig = fs::read_to_string(&existing.file)?;
            let spliced = format!("{orig}\n{source}");
            let spliced_file = temp.path().join(format!("{target_mod}.hirsel"));
            fs::write(&spliced_file, spliced)?;
            existing.file = spliced_file;
            existing.signatures = false;
            target_mod
        } else {
            // The law's own module, `std.tests.<stem>`, as the std law runner checks it: some
            // laws read their definitions' paths (codec schema paths and fingerprints).
            let file = temp.path().join(format!("{stem}.hirsel"));
            fs::write(&file, source)?;
            std_pkg.sources.push(ModuleSource {
                package_path: None,
                file,
                modules: vec!["tests".into(), stem.clone()],
                signatures: false,
                foreign: None,
                captured: None,
            });
            format!("tests/{stem}")
        };

        let all_calls: Vec<SourceCall> = pure_cases
            .into_iter()
            .map(|(n, limit, expected)| SourceCall {
                label: format!("std.{stem}:{n}"),
                export: DefPath::from_full(&format!("std@1/{mod_name}/{n}")).unwrap(),
                args: vec![],
                limit,
                expected,
            })
            .collect();

        // Split very large law files (e.g. float with 80+ laws) into moderate chunks so
        // clang -Oz compiles each wasm module quickly without O(N^2) LTO blowup.
        const MAX_BATCH_ROOTS: usize = 20;
        let mut file_failed = false;
        report.executed += 1;
        for chunk in all_calls.chunks(MAX_BATCH_ROOTS) {
            let fails = run_isolating(env, &request, &std_pkg_id, chunk);
            if !fails.is_empty() {
                file_failed = true;
                report.failures.extend(fails);
                if !filter.keep_going {
                    break;
                }
            }
        }
        if file_failed {
            report.failed += 1;
        } else {
            report.passed += 1;
        }
        if !filter.keep_going && report.failed > 0 {
            break;
        }
    }
    Ok(report)
}

/// Each failing comparison of a batch of laws. A batch that does not build is split into
/// its exports, so one export wasm32 refuses does not hide the other laws' comparisons.
pub(super) fn run_isolating(
    env: &ParityEnv,
    request: &CheckRequest,
    package: &PackageId,
    calls: &[SourceCall],
) -> Vec<String> {
    let roots: Vec<DefPath> = calls
        .iter()
        .map(|c| c.export.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let limit = calls.iter().map(|c| c.limit).max().unwrap_or(0);
    match run_source_batch(
        env,
        request.clone(),
        package,
        &roots,
        calls,
        profile_for(limit),
    ) {
        Ok(fails) => fails
            .into_iter()
            .map(|f| format!("{}: {}", f.label, f.detail))
            .collect(),
        Err(err) if roots.len() == 1 => vec![format!("{}: {err}", calls[0].label)],
        Err(err) => {
            eprintln!(
                "{}: a batch of {} exports did not build ({err}); building each alone",
                calls[0].label,
                roots.len()
            );
            roots
                .iter()
                .flat_map(|root| {
                    let alone: Vec<SourceCall> = calls
                        .iter()
                        .filter(|c| &c.export == root)
                        .cloned()
                        .collect();
                    run_isolating(env, request, package, &alone)
                })
                .collect()
        }
    }
}
