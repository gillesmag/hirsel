//! Permanent wasm32 pure-compute parity sweep across Eval, Native x86_64, and Wasmtime.
#[path = "wasm_parity/classify.rs"]
mod classify;
#[path = "wasm_parity/corpora.rs"]
mod corpora;
#[path = "wasm_parity/dform.rs"]
mod dform;
#[path = "wasm_parity/exec.rs"]
mod exec;
#[path = "wasm_parity/packets.rs"]
mod packets;
#[path = "wasm_parity/programs.rs"]
mod programs;

use corpora::{CorpusReport, Exclusions, Filter};
use exec::ParityEnv;
use hirsel_core_driver::compute::ComputeKit;
use std::{error::Error, fs, path::PathBuf};

hirsel_guard::install!();

fn absolute_input(path: PathBuf) -> Result<PathBuf, Box<dyn Error>> {
    path.canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()).into())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut checkout: Option<PathBuf> = None;
    let mut install_path: Option<PathBuf> = None;
    let mut runtime_path: Option<PathBuf> = None;
    let mut cc_path: Option<PathBuf> = None;
    let mut corpus = String::from("all");
    let mut filter_sub: Option<String> = None;
    let mut shard_index = 1usize;
    let mut shard_total = 1usize;
    let mut keep_going = false;
    let mut emit: Option<PathBuf> = None;
    let mut summary_json: Option<PathBuf> = None;
    let mut classify: Option<PathBuf> = None;
    let mut dform = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--checkout" => checkout = Some(PathBuf::from(args.next().ok_or("--checkout value")?)),
            "--install" => {
                install_path = Some(PathBuf::from(args.next().ok_or("--install value")?))
            }
            "--runtime" => {
                runtime_path = Some(PathBuf::from(args.next().ok_or("--runtime value")?))
            }
            "--cc" => cc_path = Some(PathBuf::from(args.next().ok_or("--cc value")?)),
            "--corpus" => corpus = args.next().ok_or("--corpus value")?,
            "--filter" => filter_sub = Some(args.next().ok_or("--filter value")?),
            "--shard" => {
                let s = args.next().ok_or("--shard I/N")?;
                let (i, n) = s.split_once('/').ok_or("--shard expects I/N")?;
                shard_index = i.parse()?;
                shard_total = n.parse()?;
                if shard_index == 0 || shard_index > shard_total {
                    return Err(format!("invalid shard {s}").into());
                }
            }
            "--keep-going" => keep_going = true,
            // The V2 D path (W3, P5) against Eval: core_ir, front_cases and packets.
            "--dform" => dform = true,
            "--emit" => emit = Some(PathBuf::from(args.next().ok_or("--emit value")?)),
            "--classify" => classify = Some(PathBuf::from(args.next().ok_or("--classify value")?)),
            "--summary-json" => {
                summary_json = Some(PathBuf::from(args.next().ok_or("--summary-json value")?))
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    let checkout = absolute_input(
        checkout
            .or_else(|| std::env::var_os("HIRSEL_PARITY_CHECKOUT").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(".")),
    )?;
    // An installation (//:wasm32-compute-install): the kit at `compute/` links with its
    // `bin/ld.lld`.
    let kit_dir = absolute_input(
        install_path
            .or_else(|| std::env::var_os("HIRSEL_COMPUTE_INSTALL").map(PathBuf::from))
            .ok_or("missing --install or HIRSEL_COMPUTE_INSTALL")?,
    )?
    .join("compute");
    let runtime_archive = absolute_input(
        runtime_path
            .or_else(|| std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").map(PathBuf::from))
            .ok_or("missing --runtime or HIRSEL_CORE_RT_ARCHIVE")?,
    )?;
    let cc = cc_path
        .or_else(|| std::env::var_os("CC").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cc"));

    let exclusions_path =
        checkout.join("crates/hirsel-core-driver/examples/wasm_parity/exclusions.json");
    let exclusions = fs::read_to_string(&exclusions_path)
        .map_err(|error| format!("{}: {error}", exclusions_path.display()))?;
    let exclusions: Exclusions = serde_json::from_str(&exclusions)
        .map_err(|error| format!("{}: {error}", exclusions_path.display()))?;
    exclusions.check()?;

    let mut env = ParityEnv {
        checkout,
        kit: ComputeKit::open(&kit_dir)
            .map_err(|error| format!("compute kit {}: {error}", kit_dir.display()))?,
        runtime_archive,
        cc,
        emit,
        classify: None,
        dform,
    };
    let filter = Filter {
        substr: filter_sub,
        shard_index,
        shard_total,
        keep_going,
    };

    let selected: Vec<&str> = if corpus == "all" && dform {
        vec!["core_ir", "front_cases", "packets"]
    } else if corpus == "all" {
        vec![
            "core_ir",
            "front_cases",
            "std_laws",
            "packages",
            "awfy",
            "langarena",
            "frame",
        ]
    } else {
        corpus.split(',').collect()
    };

    let mut reports: Vec<CorpusReport> = Vec::new();
    for name in selected {
        // `--classify DIR` runs no engine: each corpus's report rows go to DIR/<corpus>.jsonl.
        if let Some(dir) = &classify {
            fs::create_dir_all(dir)?;
            let file = dir.join(format!("{name}.jsonl"));
            if file.exists() {
                fs::remove_file(&file)?;
            }
            env.classify = Some(file);
        }
        let rep = match name {
            "core_ir" => corpora::run_core_ir(&env, &exclusions, &filter)?,
            "front_cases" => corpora::run_front_cases(&env, &exclusions, &filter)?,
            "packets" => packets::run_packets(&env, &filter)?,
            "std_laws" => corpora::run_std_laws(&env, &exclusions, &filter)?,
            "packages" => programs::run_packages(&env, &exclusions, &filter)?,
            "awfy" => programs::run_awfy(&env, &exclusions, &filter)?,
            "langarena" => programs::run_langarena(&env, &exclusions, &filter)?,
            "frame" => programs::run_frame(&env)?,
            other => return Err(format!("unknown corpus {other}").into()),
        };
        println!(
            "corpus {:12} enumerated={:4} executed={:4} passed={:4} failed={:4} excluded={:4}",
            rep.corpus, rep.enumerated, rep.executed, rep.passed, rep.failed, rep.excluded
        );
        if dform {
            println!("  refused by owner: {:?}", rep.refused);
        }
        for f in &rep.failures {
            let tag = if dform && dform::refusal_owner(f).is_some() {
                "REFUSED"
            } else {
                "FAIL"
            };
            eprintln!("  {tag} [{}] {f}", rep.corpus);
        }
        reports.push(rep);
    }

    if let Some(census) = dform::CENSUS.lock().unwrap().as_ref() {
        for (title, map) in [
            ("modules", &census.modules),
            ("lowered instructions", &census.insts),
            ("compared outcomes", &census.outcomes),
            ("engine depth over estimate (S4)", &census.engine),
        ] {
            println!("dform {title}:");
            for (key, n) in map {
                println!("  {n:6} {key}");
            }
        }
        if let Some((ratio, function)) = &census.engine_max {
            println!("dform largest engine ratio: {ratio:.2} at {function}");
        }
        if let Some((gap, function)) = &census.engine_gap {
            println!("dform largest engine depth past estimate: {gap} bytes at {function}");
        }
    }

    if let Some(out_path) = summary_json {
        fs::write(&out_path, serde_json::to_string_pretty(&reports)?)?;
    }

    let total_failed: usize = reports.iter().map(|r| r.failed).sum();
    if total_failed > 0 {
        return Err(format!("wasm32 parity sweep failed ({total_failed} failing items)").into());
    }
    Ok(())
}
