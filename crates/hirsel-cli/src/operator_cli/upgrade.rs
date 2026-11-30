use crate::operator_cli::finite::{Envelope, Failure as CliFailure};
use hirsel_cli_args::{ParseError, Request, UpgradeOption, VersionOption};
use hirsel_core_driver::installation::{self, Installed};
use hirsel_distribution::{
    Channel, Code, Effect, Failure, Install, PathPolicy, Status, UpgradeFacts, VersionFacts,
    display_path,
    launcher::{self, Bootstrap, Bootstrapped},
};
use serde_json::json;

use launcher::Extent as Mode;

fn contract(mode: Mode) -> &'static str {
    match mode {
        Mode::Check => "read",
        Mode::DryRun => "plan",
        Mode::Apply => "submit",
    }
}

pub(crate) fn resolve_install(query_managers: bool) -> Result<Install, Failure> {
    let executable = hirsel_host_tools::compiler_executable().map_err(|error| {
        if error.kind() == std::io::ErrorKind::Unsupported {
            Failure::input("installation", error.to_string())
        } else {
            Failure::new(
                Code::Filesystem,
                "cannot locate the running Hirsel executable",
            )
        }
    })?;
    let registration = match Installed::discover(&executable) {
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            return Err(Failure::input("installation", error.to_string()));
        }
        result => result.ok().flatten(),
    };
    crate::toolchain::observe_install(&executable, registration.as_ref(), query_managers).map_err(
        |_| {
            Failure::new(
                Code::Filesystem,
                "cannot inspect the running Hirsel executable",
            )
        },
    )
}

pub(crate) fn version(request: Request<VersionOption>) -> i32 {
    let machine = request.options.contains(&VersionOption::Json);
    let mut envelope = Envelope::read("version");
    let install = match resolve_install(false) {
        Ok(install) => install,
        Err(failure) => return fail(envelope, failure, machine),
    };
    let facts = VersionFacts {
        version: installation::version(),
        commit: install.commit,
        compiler: &hirsel_compiler_id::IDENTITY.0.to_string(),
        toolchain_sha256: install
            .receipt
            .as_ref()
            .map(|(_, receipt)| receipt.archive_sha256),
        target: hirsel_core_driver::host::HOST_TARGET.triple(),
        install_prefix: install.prefix,
        install_method: install.method,
        receipt: install.receipt.map(|(path, _)| path),
    };
    if machine {
        envelope.result = json!(facts);
        return envelope.render(true);
    }
    println!("hirsel {}", facts.version);
    println!("commit {}", facts.commit.as_deref().unwrap_or("unknown"));
    println!("compiler {}", facts.compiler);
    println!(
        "toolchain sha256 {}",
        facts
            .toolchain_sha256
            .map_or_else(|| "unknown".into(), |digest| digest.to_string())
    );
    println!("target {}", facts.target);
    println!(
        "prefix {}",
        facts
            .install_prefix
            .as_deref()
            .map_or_else(|| "unknown".into(), display_path)
    );
    println!("install {}", facts.install_method.name());
    println!(
        "receipt {}",
        facts
            .receipt
            .as_deref()
            .map_or_else(|| "none".into(), display_path)
    );
    0
}

pub(crate) fn invalid_parse(
    command: &str,
    args: &[String],
    error: ParseError,
    machine: bool,
) -> i32 {
    let mut envelope = Envelope::read(command);
    if command == "upgrade" {
        envelope.contract = contract(mode(args.iter().map(String::as_str)));
    }
    let field = match error {
        ParseError::Duplicate { option, .. } => option.trim_start_matches('-'),
        _ => "arguments",
    };
    fail(
        envelope,
        Failure::input(field, error.into_detail()),
        machine,
    )
}

fn mode<'a>(flags: impl Iterator<Item = &'a str>) -> Mode {
    let mut selected = Mode::Apply;
    for flag in flags {
        match flag {
            "--check" => return Mode::Check,
            "--dry-run" => selected = Mode::DryRun,
            _ => {}
        }
    }
    selected
}

/// `hirsel upgrade` in a compiler that runs without the launcher: move its
/// `current`-link prefix onto the launcher layout in one step.
pub(crate) fn upgrade(request: Request<UpgradeOption>) -> i32 {
    let options = &request.options;
    let machine = options.contains(&UpgradeOption::Json);
    let mode = mode(options.iter().filter_map(|option| match option {
        UpgradeOption::UpgradeCheck => Some("--check"),
        UpgradeOption::UpgradeDryRun => Some("--dry-run"),
        _ => None,
    }));
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let mut envelope = Envelope::read("upgrade");
    envelope.contract = contract(mode);
    let (channel, done) = match read(options, mode) {
        Ok(values) => values,
        Err(failure) => {
            if failure.code != Code::InvalidInput {
                envelope.target = json!(target);
            }
            return fail(envelope, failure, machine);
        }
    };
    let current = done.moved_from.as_ref().map(|tag| tag.version());
    let facts = UpgradeFacts {
        status: done.status,
        current,
        selected: done.selected.version(),
        channel: channel.name(),
        prefix: Some(done.prefix.clone()),
        asset: &done.asset,
        sha256: done.sha256,
    };
    let shown = display_path(&done.prefix);
    let selected = facts.selected;
    let was = current.map_or_else(|| "none".into(), ToString::to_string);
    envelope.target = json!(target);
    envelope.result = json!(facts);
    match (done.status, mode) {
        (Status::Available, Mode::Apply) => {
            envelope.outcome = json!({"kind":"Installed","effect":"committed"});
            let change = match done
                .moved_from
                .as_ref()
                .map(|tag| done.selected.cmp_precedence(tag))
            {
                Some(std::cmp::Ordering::Greater) => "upgraded",
                Some(std::cmp::Ordering::Less) => "downgraded",
                _ => "moved",
            };
            envelope.result["status"] = json!(change);
            envelope.result["notes"] = json!(done.notes);
            if !machine {
                println!("Moved {shown} onto the launcher with Hirsel {selected} (was {was}).");
                for note in &done.notes {
                    println!("{note}");
                }
            }
        }
        (Status::Available, _) => {
            envelope.exit = 1;
            if !machine {
                println!("Hirsel {was} in {shown} can move onto the launcher with {selected}.");
            }
        }
        (Status::Planned, _) => {
            envelope.outcome["kind"] = json!("Planned");
            if !machine {
                println!(
                    "Would move {shown} onto the launcher with Hirsel {selected} (was {was})."
                );
                println!("asset {}", facts.asset);
                println!("sha256 {}", facts.sha256);
                println!("prefix {shown}");
            }
        }
        (Status::Current | Status::Ahead, _) => {
            if !machine {
                println!("Hirsel {selected} is up to date.");
            }
        }
    }
    if machine {
        return envelope.render(true);
    }
    envelope.exit
}

fn read(options: &[UpgradeOption], mode: Mode) -> Result<(Channel, Bootstrapped), Failure> {
    use UpgradeOption as Opt;
    if options.contains(&Opt::UpgradeCheck) && options.contains(&Opt::UpgradeDryRun) {
        return Err(Failure::input(
            "mode",
            "--check and --dry-run are mutually exclusive",
        ));
    }
    let pin = options.iter().find_map(|option| match option {
        Opt::UpgradeVersion(value) => Some(value.as_str()),
        _ => None,
    });
    let named = options.iter().find_map(|option| match option {
        Opt::UpgradeChannel(value) => Some(value.as_str()),
        _ => None,
    });
    let channel = Channel::select(pin, named)?;
    let install = resolve_install(true)?;
    let path = install
        .receipt
        .as_ref()
        .map_or(PathPolicy::Preserve, |(_, receipt)| receipt.path.policy);
    let prefix = install.into_prefix()?;
    let done = launcher::install(&Bootstrap {
        prefix: &prefix,
        channel: &channel,
        path,
        mode,
        check_path: false,
    })?;
    Ok((channel, done))
}

fn fail(mut envelope: Envelope<'_>, mut failure: Failure, machine: bool) -> i32 {
    envelope.outcome["effect"] = json!(failure.effect.name());
    if !machine {
        eprintln!("hirsel: {}: {}", failure.code.name(), failure.detail);
        if failure.effect != Effect::None {
            eprintln!("effect {}", failure.effect.name());
        }
        for next in &failure.next {
            eprintln!("{next}");
        }
        return failure.code.exit();
    }
    envelope.next = std::mem::take(&mut failure.next)
        .into_iter()
        .map(serde_json::Value::String)
        .collect();
    envelope.fail(CliFailure::distribution(failure));
    envelope.render(true)
}
