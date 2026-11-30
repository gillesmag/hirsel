//! The private `hirsel-install-<target>` worker behind the bootstrap script.
//!
//! `install` puts the signed launcher at `bin/hirsel` and lets it select and
//! activate the compiler. `prune` and `uninstall` are quiesced maintenance.
use crate::{
    Channel, Failure, Locked, PathPolicy, ReleaseSource, Result, Status, display_path,
    install::shell_quote,
    launcher::{self, Authority, Bootstrap, Extent},
};
use std::{ffi::OsString, path::PathBuf};

const USAGE: &str = "usage: hirsel-install install|prune|uninstall [options]
  install [--prefix PATH] [--version TAG | --channel latest|canary|nightly] [--check | --dry-run]
          [--no-modify-path] [--asset-base URL]
  prune --quiesced [--prefix PATH]
  uninstall --quiesced [--prefix PATH] [--no-modify-path]
Stop running Hirsel processes before maintenance. The writer lock does not stop readers.";

/// Run the production worker with `args` (without argv[0]) and return its
/// exit status.
pub fn main(args: Vec<OsString>) -> i32 {
    let result = source(&args).and_then(|source| {
        let authority = Authority::production(&source);
        run(args, &authority)
    });
    match result {
        Ok(code) => code,
        Err(failure) => {
            eprintln!(
                "hirsel-install: {}: {}",
                failure.code.name(),
                failure.detail
            );
            if failure.effect != crate::Effect::None {
                eprintln!("effect {}", failure.effect.name());
            }
            for next in &failure.next {
                eprintln!("next {next}");
            }
            failure.code.exit()
        }
    }
}

/// Run one worker verb under `authority`. The qualification executable
/// enters here with its harness's release root.
pub fn run(args: Vec<OsString>, authority: &Authority<'_>) -> Result<i32> {
    let mut args = args.into_iter();
    match args.next().as_ref().and_then(|verb| verb.to_str()) {
        Some("install") => install(options(args)?, authority),
        Some("prune") => prune(options(args)?),
        Some("uninstall") => uninstall(options(args)?),
        Some("--help" | "-h") if args.len() == 0 => {
            println!("{USAGE}");
            Ok(0)
        }
        _ => Err(Failure::input("arguments", USAGE)),
    }
}

#[derive(Default)]
struct Options {
    check: bool,
    dry_run: bool,
    version: Option<String>,
    channel: Option<String>,
    prefix: Option<PathBuf>,
    no_modify_path: bool,
    quiesced: bool,
    asset_base: Option<String>,
}

fn options(args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args;
    let mut seen = std::collections::BTreeSet::new();
    let invalid = |detail: String| Failure::input("arguments", detail);
    while let Some(arg) = args.next() {
        let flag = arg
            .to_str()
            .ok_or_else(|| invalid("arguments must be UTF-8".into()))?
            .to_owned();
        if !seen.insert(flag.clone()) {
            return Err(invalid(format!("duplicate option {flag}")));
        }
        let mut value = || {
            args.next()
                .ok_or_else(|| invalid(format!("{flag} requires a value")))
        };
        let mut text = || {
            value()?
                .into_string()
                .map_err(|_| invalid(format!("{flag} must be UTF-8")))
        };
        match flag.as_str() {
            "--prefix" => options.prefix = Some(value()?.into()),
            "--version" => options.version = Some(text()?),
            "--asset-base" => options.asset_base = Some(text()?),
            "--check" => options.check = true,
            "--dry-run" => options.dry_run = true,
            "--channel" => options.channel = Some(text()?),
            "--no-modify-path" => options.no_modify_path = true,
            "--quiesced" => options.quiesced = true,
            other => return Err(invalid(format!("unknown option {other}"))),
        }
    }
    if options.check && options.dry_run {
        return Err(Failure::input(
            "mode",
            "--check and --dry-run are mutually exclusive",
        ));
    }
    Ok(options)
}

fn prefix(options: &Options) -> Result<PathBuf> {
    if let Some(prefix) = &options.prefix {
        return Ok(prefix.clone());
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| Failure::input("prefix", "HOME is not set; pass --prefix"))?;
    Ok(home.join(".hirsel"))
}

/// Launcher images and archives come from `--asset-base` when the script
/// names one. Signed records always come from the published catalog.
fn source(args: &[OsString]) -> Result<ReleaseSource> {
    let base = args
        .iter()
        .position(|arg| arg == "--asset-base")
        .and_then(|at| args.get(at + 1))
        .map(|base| {
            base.to_str()
                .ok_or_else(|| Failure::input("asset-base", "--asset-base must be UTF-8"))
        })
        .transpose()?;
    match base {
        None => Ok(ReleaseSource::published()),
        Some(base) => match base.strip_prefix("file://") {
            Some(directory) => ReleaseSource::pinned_directory(directory.as_ref()),
            None => ReleaseSource::pinned_https(base),
        },
    }
}

fn install(options: Options, authority: &Authority<'_>) -> Result<i32> {
    if options.quiesced {
        return Err(Failure::input("quiesced", "--quiesced is for maintenance"));
    }
    let channel = Channel::select(options.version.as_deref(), options.channel.as_deref())?;
    let done = launcher::bootstrap(
        &Bootstrap {
            prefix: &prefix(&options)?,
            channel: &channel,
            path: if options.no_modify_path {
                PathPolicy::NoModify
            } else {
                PathPolicy::Manage
            },
            mode: match (options.check, options.dry_run) {
                (true, _) => Extent::Check,
                (_, true) => Extent::DryRun,
                _ => Extent::Apply,
            },
            check_path: options.prefix.is_none(),
        },
        authority,
    )?;
    let selected = done.selected.version();
    let shown = display_path(&done.prefix);
    let was = done.moved_from.as_ref().map(|tag| tag.version());
    match (done.status, was) {
        (Status::Current | Status::Ahead, _) => println!("Hirsel {selected} is up to date."),
        (Status::Planned, None) => println!("Would install Hirsel {selected} in {shown}."),
        (Status::Planned, Some(was)) => {
            println!("Would move {shown} onto the launcher with Hirsel {selected} (was {was}).");
        }
        (Status::Available, None) if options.check => {
            println!("Hirsel {selected} is available to install.");
        }
        (Status::Available, Some(was)) if options.check => {
            println!("Hirsel {was} in {shown} can move onto the launcher with {selected}.");
        }
        (Status::Available, None) => println!("Installed Hirsel {selected} in {shown}."),
        (Status::Available, Some(was)) => {
            println!("Moved {shown} onto the launcher with Hirsel {selected} (was {was}).");
        }
    }
    if done.status == Status::Planned {
        println!("asset {}", done.asset);
        println!("sha256 {}", done.sha256);
    }
    for note in &done.notes {
        println!("{note}");
    }
    Ok((options.check && done.status == Status::Available) as i32)
}

fn maintenance(options: &Options, verb: &str) -> Result<Option<Locked>> {
    if !options.quiesced {
        return Err(Failure::input(
            "quiesced",
            format!(
                "{verb} requires --quiesced. Running Hirsel processes can break during maintenance. The writer lock does not stop readers."
            ),
        ));
    }
    if options.check
        || options.dry_run
        || options.version.is_some()
        || options.channel.is_some()
        || options.asset_base.is_some()
    {
        return Err(Failure::input(
            "arguments",
            format!("invalid option for {verb}"),
        ));
    }
    Locked::open(&prefix(options)?, false)
}

fn prune(options: Options) -> Result<i32> {
    if options.no_modify_path {
        return Err(Failure::input(
            "arguments",
            "--no-modify-path is for install or uninstall",
        ));
    }
    if let Some(locked) = maintenance(&options, "prune")? {
        launcher::prune_managed(&locked)?;
    }
    Ok(0)
}

fn uninstall(options: Options) -> Result<i32> {
    let shown = display_path(&prefix(&options)?);
    let removed = match maintenance(&options, "uninstall")? {
        Some(locked) => launcher::remove_managed(&locked, options.no_modify_path)?,
        None => None,
    };
    let Some(removed) = removed else {
        println!("Hirsel is not installed in {shown}.");
        return Ok(0);
    };
    println!("Removed Hirsel from {shown}.");
    for kept in &removed.kept {
        println!(
            "Kept {} (not installed by Hirsel).",
            shell_quote(&display_path(kept))
        );
    }
    for note in &removed.notes {
        println!("{note}");
    }
    Ok(0)
}
