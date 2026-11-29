use crate::operator_cli::finite::{Envelope, Failure as CliFailure};
use hirsel_cli_args::{ParseError, Request, UpgradeOption, VersionOption};
use hirsel_core_driver::installation::{self, Installed};
use hirsel_distribution::{
    Change, Channel, Code, Effect, Failure, Identity, Install, ReleaseSource, Status, UpgradeFacts,
    VersionFacts, display_path, worker,
};
use serde_json::json;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Check,
    DryRun,
    Apply,
}

impl Mode {
    fn contract(self) -> &'static str {
        match self {
            Self::Check => "read",
            Self::DryRun => "plan",
            Self::Apply => "submit",
        }
    }
}

fn resolve_install(query_managers: bool) -> Result<Install, Failure> {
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
    let image = hirsel_host_tools::compiler_executable_metadata(&executable).map_err(|_| {
        Failure::new(
            Code::Filesystem,
            "cannot inspect the running Hirsel executable",
        )
    })?;
    Ok(Install::observe(
        &Identity {
            executable: &executable,
            executable_metadata: &image,
            registered_root: registration
                .as_ref()
                .map(|installed| installed.root.as_path()),
            version: installation::version(),
            target: hirsel_core_driver::host::HOST_TARGET.triple(),
        },
        query_managers,
    ))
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
        envelope.contract = mode(args.iter().map(String::as_str)).contract();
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
    envelope.contract = mode.contract();
    let (channel, active, plan, status, source) = match read(options, mode, target) {
        Ok(values) => values,
        Err(failure) => {
            if failure.code != Code::InvalidInput {
                envelope.target = json!(target);
            }
            return fail(envelope, failure, machine);
        }
    };
    let facts = UpgradeFacts {
        status,
        current: Some(active.tag.version()),
        selected: plan.selected.version(),
        channel: channel.name(),
        prefix: Some(active.prefix.clone()),
        asset: &plan.asset,
        sha256: plan.sha256,
    };
    envelope.target = json!(target);
    if mode == Mode::Apply && status == Status::Available {
        let applied = match worker::install(
            &source,
            &plan,
            &active.prefix,
            Some(&active.receipt),
            active.receipt.path.policy,
            "hirsel upgrade",
            &(),
        ) {
            Ok(applied) => applied,
            Err(failure) => return fail(envelope, failure, machine),
        };
        envelope.outcome = json!({"kind":"Installed","effect":"committed"});
        let mut result = json!(facts);
        result["status"] = json!(match &applied.change {
            Change::Current => "recovered",
            Change::Upgraded(_) => "upgraded",
            Change::Downgraded(_) => "downgraded",
            Change::Installed => "installed",
        });
        result["notes"] = json!(applied.notes);
        envelope.result = result;
        if machine {
            return envelope.render(true);
        }
        worker::report(&applied, &plan.selected, &active.prefix);
        return 0;
    }
    if status == Status::Available {
        envelope.exit = 1;
    } else if status == Status::Planned {
        envelope.outcome["kind"] = json!("Planned");
    }
    if machine {
        envelope.result = json!(facts);
        return envelope.render(true);
    }
    let current = active.tag.version();
    let selected = facts.selected;
    match status {
        Status::Current => println!("Hirsel {current} is up to date."),
        Status::Ahead => println!("Keeping Hirsel {current} (selected {selected})."),
        Status::Available => println!("Hirsel {current} → {selected} is available."),
        Status::Planned => {
            println!("Would install Hirsel {selected} (was {current}).");
            println!("asset {}", facts.asset);
            println!("sha256 {}", facts.sha256);
            println!(
                "prefix {}",
                display_path(facts.prefix.as_deref().unwrap_or(Path::new("")))
            );
        }
    }
    envelope.exit
}

fn read(
    options: &[UpgradeOption],
    mode: Mode,
    target: &str,
) -> Result<
    (
        Channel,
        hirsel_distribution::Active,
        hirsel_distribution::Plan,
        Status,
        ReleaseSource,
    ),
    Failure,
> {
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
    let prerelease = options.contains(&Opt::UpgradePrerelease);
    let channel = match (pin, prerelease) {
        (Some(_), true) => {
            return Err(Failure::input(
                "version",
                "--version and --prerelease are mutually exclusive",
            ));
        }
        (Some(pin), false) => Channel::Exact(pin.parse()?),
        (None, true) => Channel::Prerelease,
        (None, false) => Channel::Default,
    };
    let active = resolve_install(true)?.into_active()?;
    let source = ReleaseSource::published();
    let plan = source.resolve(&channel, target)?;
    let status = plan.status(
        &channel,
        Some((&active.tag, active.receipt.archive_sha256)),
        &active.history,
        mode == Mode::DryRun,
    )?;
    active.check_retained(&plan)?;
    Ok((channel, active, plan, status, source))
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
