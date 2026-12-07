//! Resolve and install one exact release for an automation job. Selection
//! reads the argument and the checkout's own pin. Bindings, the environment
//! and the user default do not apply.
use super::{Authority, catalog, generations, lock, output, state};
use crate::{
    Code, Digest, Failure, Result,
    host::HOST,
    install::valid_hex,
    selection::{self, Invocation, Release, Request, Resolution, Source, Winner},
};
use hirsel_cli_args::ToolchainOption as Opt;
use hirsel_envelope::{ContractMode, Effect, Outcome};
use serde_json::json;
use std::{ffi::OsString, io::Read, path::Path};

const RESOLVE: &str = "toolchain setup resolve";
const INSTALL: &str = "toolchain setup install";

/// The finite command name and contract of a setup invocation.
pub(super) fn command(args: &[OsString]) -> Option<(&'static str, ContractMode)> {
    let [toolchain, setup, verb, ..] = args else {
        return None;
    };
    if toolchain != "toolchain" || setup != "setup" {
        return None;
    }
    match verb.to_str() {
        Some("resolve") => Some((RESOLVE, ContractMode::Read)),
        Some("install") => Some((INSTALL, ContractMode::Submit)),
        _ => None,
    }
}

macro_rules! value {
    ($options:expr, $variant:ident) => {
        $options.iter().find_map(|option| match option {
            Opt::$variant(value) => Some(value.as_str()),
            _ => None,
        })
    };
}

fn targets(options: &[Opt]) -> Result<Vec<String>> {
    let Some(list) = value!(options, SetupTargets) else {
        return Ok(Vec::new());
    };
    let targets: Vec<String> = list.split(',').map(str::to_owned).collect();
    if targets.iter().any(String::is_empty) {
        return Err(Failure::input(
            "targets",
            "expected target names separated by commas",
        ));
    }
    Ok(targets)
}

fn digest(field: &'static str, text: &str) -> Result<Digest> {
    if !valid_hex(text, 64) {
        return Err(Failure::input(
            field,
            "expected 64 lowercase hexadecimal digits",
        ));
    }
    text.parse()
}

pub(super) fn run(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
    options: &[Opt],
) -> Result<()> {
    match command(&invocation.arguments) {
        Some((RESOLVE, _)) => resolve(home, executable, invocation, authority, options),
        Some(_) => install(home, executable, invocation, authority, options),
        None => Err(Failure::input(
            "arguments",
            "use toolchain setup resolve or toolchain setup install",
        )),
    }
}

fn resolve(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
    options: &[Opt],
) -> Result<()> {
    let targets = targets(options)?;
    let root = value!(options, SetupCheckoutRoot);
    let pin = root
        .map(|root| selection::pinned_within(&invocation.directory, Path::new(root)))
        .transpose()?
        .flatten();
    let winner = match (value!(options, SetupVersion), &pin, root) {
        (Some(spec), ..) => Winner {
            source: Source::Argument,
            request: Request::Published(spec.parse().map_err(|mut e: Failure| {
                e.field = Some("version");
                e
            })?),
        },
        (None, Some(pin), _) => pin.clone(),
        (None, None, Some(root)) => {
            return Err(Failure::input(
                "toolchain",
                format!(
                    "no toolchain pin from {} up to the checkout root {root}; pass --version",
                    invocation.directory.display()
                ),
            ));
        }
        (None, None, None) => {
            return Err(Failure::input(
                "checkout-root",
                "pass --version, or --checkout-root to read the project pin",
            ));
        }
    };
    // A catalog directory replaces the network catalog for this resolution.
    let mirror = value!(options, SetupCatalog)
        .map(|directory| catalog::Mirror::new(Path::new(directory)))
        .transpose()?;
    let mirrored;
    let (authority, offline) = match &mirror {
        Some(mirror) => {
            mirrored = Authority {
                catalog: mirror,
                ..*authority
            };
            (&mirrored, false)
        }
        None => (authority, invocation.offline),
    };
    let Resolution::Release(release) = catalog::resolve(
        home,
        executable,
        catalog::Selection::Project(&winner),
        authority,
        offline,
        state(home)?.as_ref(),
        &targets,
    )?
    else {
        unreachable!()
    };
    let locked = lock(home, true)?.expect("created manager home");
    catalog::recheck(&locked, authority, &release)?;
    catalog::remember(&locked, &release.tag, release.record, &release.envelope)?;
    drop(locked);
    report(home, &winner, pin.as_ref(), &release, None, options)
}

/// Standard input to EOF: empty for an anonymous lookup, or one credential.
fn credential() -> Result<Option<String>> {
    let invalid = || Failure::input("verify", "expected one credential on standard input");
    let mut text = String::new();
    std::io::stdin()
        .take(8193)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    let token = text.trim();
    if token.len() > 8192 || token.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return Err(invalid());
    }
    Ok((!token.is_empty()).then(|| token.to_owned()))
}

fn install(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
    options: &[Opt],
) -> Result<()> {
    let record = value!(options, SetupRecord)
        .ok_or_else(|| Failure::input("record", "setup install requires --record"))?;
    let record = digest("record", record)?;
    let targets = targets(options)?;
    let checksum = value!(options, SetupChecksum)
        .map(|text| digest("checksum", text))
        .transpose()?;
    let attested = match value!(options, SetupVerify) {
        None | Some("signature") => false,
        Some("signature+attestation") => true,
        Some(_) => {
            return Err(Failure::input(
                "verify",
                "expected signature or signature+attestation",
            ));
        }
    };
    if attested && invocation.offline {
        return Err(Failure::input(
            "verify",
            "signature+attestation needs the network; drop HIRSEL_OFFLINE and --offline",
        ));
    }
    let token = attested.then(credential).transpose()?;
    let winner = Winner {
        source: Source::Argument,
        request: Request::Record(record),
    };
    let Resolution::Release(release) = catalog::resolve(
        home,
        executable,
        catalog::Selection::Project(&winner),
        authority,
        true,
        state(home)?.as_ref(),
        &targets,
    )?
    else {
        unreachable!()
    };
    let admission = generations::Admission {
        offline: invocation.offline,
        archive: value!(options, SetupArchive).map(Path::new),
        checksum,
        provenance: token.as_ref().map(Option::as_deref),
        export: value!(options, SetupExportArchive).map(Path::new),
    };
    let (_lease, reuse) = generations::admit(home, &release, &admission, authority)?;
    // The job uses the returned root directly, so collection must not take it.
    let locked = lock(home, false)?
        .ok_or_else(|| Failure::new(Code::StaleInstall, "manager home disappeared"))?;
    generations::keep(&locked, &release, true)?;
    drop(locked);
    report(home, &winner, None, &release, Some(reuse), options)
}

fn report(
    home: &Path,
    winner: &Winner,
    pin: Option<&Winner>,
    release: &Release,
    reuse: Option<generations::Reuse>,
    options: &[Opt],
) -> Result<()> {
    let installed = generations::lease(home, state(home)?.as_ref(), release)?.is_some();
    let (source, request) = match (&winner.source, &winner.request) {
        (Source::Project(_), Request::Pinned(pin)) => ("project", pin.request.to_string()),
        (_, Request::Record(record)) => ("argument", format!("record:{record}")),
        (_, Request::Published(selector)) => ("argument", selector.to_string()),
        _ => unreachable!(),
    };
    let pin = pin.and_then(|winner| match (&winner.source, &winner.request) {
        (Source::Project(path), Request::Pinned(pin)) => Some(json!({
            "path": path.to_str(),
            "request": pin.request.to_string(),
            "release": pin.release.version().to_string(),
            "record_sha256": pin.record,
        })),
        _ => None,
    });
    let mut result = json!({
        "version": release.tag.version().to_string(),
        "tag": release.tag,
        "commit": release.commit,
        "host": HOST,
        "root": release.root.to_str(),
        "bin": release.root.to_str(),
        "record_sha256": release.record,
        "archive_sha256": release.archive,
        "archive_size": release.size,
        "targets": release.targets,
        "installed": installed,
        "source": source,
        "request": request,
        "pin": pin,
    });
    let (command, contract, outcome, effect) = match reuse {
        None => (RESOLVE, ContractMode::Read, "Observed", Effect::None),
        Some(reuse) => {
            result["reused"] = reuse.name().into();
            if reuse == generations::Reuse::Installed {
                (INSTALL, ContractMode::Submit, "Observed", Effect::None)
            } else {
                (
                    INSTALL,
                    ContractMode::Submit,
                    "Installed",
                    Effect::Committed,
                )
            }
        }
    };
    if options.contains(&Opt::Json) {
        output::emit_ok(command, contract, Outcome::new(outcome, effect), result);
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("setup facts serialize")
        );
    }
    Ok(())
}
