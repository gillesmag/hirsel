//! Compile one package directory through the supervisor and print how it ended:
//! `compile <hirsel> <scratch> <package> <target> <settings.hcfg>`.

use hirsel_compiler::{ModulePolicy, Request};
use hirsel_core_layout::Target;
use hirsel_mod::Backend;
use std::time::Instant;

hirsel_guard::install!();

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, worker, scratch, package, target, settings, tail @ ..] = &args[..] else {
        eprintln!(
            "usage: compile <hirsel> <scratch> <package> <target> <settings.hcfg> [--set KEY=VALUE ...] [export selector JSON ...]"
        );
        std::process::exit(2);
    };
    let file = hirsel_config_schema::read_file::<hirsel_config_schema::host_v1::PackSession>(
        std::path::Path::new(settings),
    )
    .expect("pack host settings");
    let mut rest = tail;
    let mut assignments = Vec::new();
    while let [flag, value, more @ ..] = rest {
        if flag != "--set" {
            break;
        }
        assignments.push(value.as_str());
        rest = more;
    }
    let policy = ModulePolicy::resolve(
        file.host.compiler.as_ref(),
        &assignments,
        hirsel_guard::limit().unwrap_or(hirsel_guard::DEFAULT_LIMIT),
    )
    .expect("compiler resource settings");
    let service = policy.service(worker.into(), scratch.into());
    let mut files = Vec::new();
    for entry in std::fs::read_dir(package).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let name = entry.file_name().into_string().unwrap();
            files.push((name, std::fs::read(entry.path()).unwrap()));
        }
    }
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, bytes)| (&name[..], &bytes[..]))
        .collect();
    let target = Target::from_triple(target).unwrap();
    let exports = rest
        .iter()
        .map(|s| serde_json::from_str(s).expect("export selector JSON"))
        .collect::<Vec<_>>();
    let request = Request {
        files: &files,
        target,
        backend: Backend::Cranelift,
        policy: 0,
    };
    let started = Instant::now();
    let answer = service.compile_exports(&request, &exports);
    let took = started.elapsed();
    match answer {
        Ok(built) => println!(
            "ok {} bytes, {} entries in {took:?}",
            built.bytes.len(),
            hirsel_mod::Module::parse(&built.bytes)
                .unwrap()
                .entries()
                .count()
        ),
        Err(refusal) => println!("{refusal:?} in {took:?}"),
    }
}
