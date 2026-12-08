//! Refuse nonlocal and non-executing uses before routing the compiler request.
use super::{Opt, Request};
use hirsel_core_driver::{CheckProduct, NativeOptions};
use hirsel_core_ids::DefPath;
use hirsel_test_runner::test_run::{DirRebindings, DirRequests};

pub(super) fn requested(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--rebind-dir" || arg.starts_with("--rebind-dir="))
}

pub(super) fn validate(request: &Request<Opt>) -> Result<(), String> {
    if !request
        .options
        .iter()
        .any(|opt| matches!(opt, Opt::RebindDir(_)))
    {
        return Ok(());
    }
    for option in &request.options {
        let flag = match option {
            Opt::Workspace => "--workspace",
            Opt::TestRemote(_) => "--remote",
            Opt::Replay => "--replay",
            Opt::LinkOnly => "--link-only",
            Opt::Output(_) => "-o",
            Opt::Inputs(_) => "--inputs",
            Opt::ShowSettings => "--show-settings",
            Opt::ListTests => "--list",
            Opt::TestFailed => "--failed",
            Opt::TestSince(_) => "--since",
            Opt::PropertyCorpus(_) => "--property-corpus",
            Opt::Emulator(_) => "--emulator",
            Opt::TestBackend(engines)
                if engines.split(',').any(|engine| engine.trim() == "eval") =>
            {
                "--backend eval"
            }
            _ => continue,
        };
        return Err(format!("--rebind-dir cannot be used with {flag}"));
    }
    if request.command.name == "test"
        && request
            .options
            .iter()
            .filter(|opt| matches!(opt, Opt::TestExact(_)))
            .count()
            != 1
    {
        return Err("--rebind-dir on test requires one --exact definition".into());
    }
    Ok(())
}

pub(super) fn read(options: &[Opt]) -> Result<DirRequests, String> {
    let mut requests = DirRequests::default();
    for option in options {
        if let Opt::RebindDir(value) = option {
            requests.add(value)?;
        }
    }
    Ok(requests)
}

pub(super) fn program_grants(
    command: &str,
    enabled: bool,
    app: &mut hirsel_pkg::package_dir::PackageDir,
    grants: &mut hirsel_pkg::package_dir::Grants,
) -> Result<(), String> {
    if enabled && command == "run" && app.program.is_none() {
        return Err("--rebind-dir requires manifest program grants".into());
    }
    app.program_grants(command, grants)
}

pub(super) fn run(
    command: &str,
    requests: &DirRequests,
    product: &CheckProduct,
    entry: Option<&DefPath>,
    options: Option<&mut Result<NativeOptions, Box<dyn std::error::Error>>>,
) -> Result<Option<DirRebindings>, Box<dyn std::error::Error>> {
    if command != "run" || requests.is_empty() {
        return Ok(None);
    }
    let entry = entry.ok_or("--rebind-dir requires a checked entry")?;
    let Some(Ok(options)) = options else {
        return Ok(None);
    };
    let resolved = requests.resolve(entry, product.entry_decl(entry)?, &mut options.directories)?;
    options.keep_image = false;
    Ok(Some(resolved))
}
