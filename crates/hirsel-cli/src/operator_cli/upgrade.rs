use crate::operator_cli::finite::{Envelope, Failure as CliFailure};
use hirsel_cli_args::{ParseError, Request, UpgradeOption, VersionOption};
use hirsel_core_driver::installation::{self, Installed};
use hirsel_distribution::{
    Channel, Code, Effect, Failure, Install, VersionFacts, display_path, launcher,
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

pub(crate) fn version(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<VersionOption>,
) -> i32 {
    let machine = request.options.contains(&VersionOption::Json);
    let mut envelope = Envelope::read("version");
    let install = match resolve_install(false) {
        Ok(install) => install,
        Err(failure) => return fail(envelope, failure, machine),
    };
    let version = match installation::version() {
        Ok(version) => version,
        Err(error) => {
            return fail(
                envelope,
                Failure::new(Code::IntegrityFailure, error.to_string()),
                machine,
            );
        }
    };
    let facts = VersionFacts {
        version,
        commit: install.commit,
        compiler: &compiler.0.to_string(),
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

/// `hirsel upgrade` in the compiler itself. The public launcher upgrades a
/// launcher prefix and a package manager its own install, so the compiler
/// only says which of them owns this installation. It never touches a prefix.
pub(crate) fn upgrade(request: Request<UpgradeOption>) -> i32 {
    let options = &request.options;
    let machine = options.contains(&UpgradeOption::Json);
    let mode = mode(options.iter().filter_map(|option| match option {
        UpgradeOption::UpgradeCheck => Some("--check"),
        UpgradeOption::UpgradeDryRun => Some("--dry-run"),
        _ => None,
    }));
    let mut envelope = Envelope::read("upgrade");
    envelope.contract = contract(mode);
    let failure = refusal(options);
    if failure.code != Code::InvalidInput {
        envelope.target = json!(hirsel_core_driver::host::HOST_TARGET.triple());
    }
    fail(envelope, failure, machine)
}

fn refusal(options: &[UpgradeOption]) -> Failure {
    use UpgradeOption as Opt;
    if options.contains(&Opt::UpgradeCheck) && options.contains(&Opt::UpgradeDryRun) {
        return Failure::input("mode", "--check and --dry-run are mutually exclusive");
    }
    let pin = options.iter().find_map(|option| match option {
        Opt::UpgradeVersion(value) => Some(value.as_str()),
        _ => None,
    });
    let named = options.iter().find_map(|option| match option {
        Opt::UpgradeChannel(value) => Some(value.as_str()),
        _ => None,
    });
    if let Err(failure) = Channel::select(pin, named) {
        return failure;
    }
    match resolve_install(true) {
        Ok(install) => install.refusal,
        Err(failure) => failure,
    }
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
