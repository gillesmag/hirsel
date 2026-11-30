//! The private `hirsel-install-<target>` worker behind the bootstrap script,
//! and the in-process apply used by `hirsel upgrade`.
//!
//! `prepare` resolves, preflights and downloads without touching the prefix.
//! `apply` reopens those private inputs, rehashes the archive descriptor and
//! runs the prefix transaction. `uninstall` removes an owned installation.
use crate::{
    Applied, ArchiveLimits, Change, Channel, Code, Digest, Effect, Failure, Hooks, Locked,
    PathPolicy, Plan, Receipt, ReleaseSource, Request, Result, Status, Tag, display_path, fsx,
    install::{check_fresh_path, shell_quote},
    release::checksum,
    transaction::{
        Bootstrap, Recovery,
        legacy::{Legacy, with_alternative},
    },
    tree::{check_contents, smoke},
};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use crate::host::HOST;

const PLAN: &str = "plan.json";
const SUMS: &str = "SHA256SUMS";
const ARCHIVE: &str = "archive.tar.gz";
const LEGACY_SUMS: &str = "legacy-SHA256SUMS";
const LEGACY_ARCHIVE: &str = "legacy-archive.tar.gz";
const EXPECTED: &str = "expected-sha256";
const READY: &str = "ready";
const USAGE: &str = "usage: hirsel-install prepare|apply|prune|uninstall [options]
  prune --quiesced [--prefix PATH]
  uninstall --quiesced [--prefix PATH] [--no-modify-path]
Stop running Hirsel processes before maintenance. The writer lock does not stop readers.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    v: u8,
    prefix: PathBuf,
    target: String,
    tag: Tag,
    asset: String,
    sha256: Digest,
    path: PathPolicy,
    default_fresh: bool,
    expect: Option<Receipt>,
    legacy: Option<PreparedLegacy>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedLegacy {
    installation: Legacy,
    sha256: Digest,
}

/// Download `plan` privately and run the transaction against the receipt the
/// caller planned from. The CLI calls this in-process.
pub fn install(
    source: &ReleaseSource,
    plan: &Plan,
    prefix: &Path,
    expect: Option<&Receipt>,
    path: PathPolicy,
    installed_by: &'static str,
    hooks: &dyn Hooks,
) -> Result<Applied> {
    let private = tempfile::Builder::new()
        .prefix("hirsel-download-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .map_err(fsx::io_failure("create private download directory"))?;
    let mut archive = source
        .download(plan, private.path(), Default::default())?
        .into_file();
    let locked = Locked::open(prefix, &plan.target, expect.is_none())?
        .ok_or_else(|| Failure::new(Code::StaleInstall, "the installation disappeared"))?;
    locked.apply(
        Request {
            plan,
            archive: &mut archive,
            installed_by,
            path,
            expect,
        },
        hooks,
    )
}

/// Run the worker with `args` (without argv[0]) and return its exit status.
pub fn main(args: Vec<OsString>, hooks: &dyn Hooks) -> i32 {
    let mut args = args.into_iter();
    let result = match args.next().as_ref().and_then(|verb| verb.to_str()) {
        Some("install-signed") => {
            let args: Vec<_> = args.collect();
            match args.as_slice() {
                [prefix, tag] => tag
                    .to_str()
                    .ok_or_else(|| Failure::input("version", "expected a release tag"))
                    .and_then(|tag| {
                        crate::launcher::install_signed(Path::new(prefix), tag.parse()?)
                    })
                    .map(|()| 0),
                _ => Err(Failure::input("arguments", "use install-signed PREFIX TAG")),
            }
        }
        Some("prepare") => options(args).and_then(prepare),
        Some("apply") => options(args).and_then(|options| apply(options, hooks)),
        Some("prune") => options(args).and_then(|options| prune(options, hooks)),
        Some("uninstall") => options(args).and_then(|options| uninstall(options, hooks)),
        Some("--help" | "-h") if args.len() == 0 => {
            println!("{USAGE}");
            Ok(0)
        }
        _ => Err(Failure::input("arguments", USAGE)),
    };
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

#[derive(Default)]
struct Options {
    dir: Option<PathBuf>,
    check: bool,
    dry_run: bool,
    version: Option<String>,
    prerelease: bool,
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
        match flag.as_str() {
            "--dir" => options.dir = Some(value()?.into()),
            "--prefix" => options.prefix = Some(value()?.into()),
            "--version" => {
                let text = value()?;
                options.version = Some(
                    text.into_string()
                        .map_err(|_| invalid("--version must be UTF-8".into()))?,
                );
            }
            "--asset-base" => {
                let text = value()?;
                options.asset_base = Some(
                    text.into_string()
                        .map_err(|_| invalid("--asset-base must be UTF-8".into()))?,
                );
            }
            "--check" => options.check = true,
            "--dry-run" => options.dry_run = true,
            "--prerelease" => options.prerelease = true,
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
    if options.version.is_some() && options.prerelease {
        return Err(Failure::input(
            "version",
            "--version and --prerelease are mutually exclusive",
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

fn private_dir(options: &Options) -> Result<&Path> {
    let dir = options
        .dir
        .as_deref()
        .ok_or_else(|| Failure::input("dir", "--dir names the private working directory"))?;
    let meta = dir
        .symlink_metadata()
        .map_err(|error| Failure::filesystem("inspect private directory", error))?;
    if !dir.is_absolute()
        || !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(Failure::new(
            Code::UnownedPrefix,
            "--dir must be an absolute private directory",
        ));
    }
    Ok(dir)
}

fn source(options: &Options) -> Result<ReleaseSource> {
    match options.asset_base.as_deref() {
        None => Ok(ReleaseSource::published()),
        Some(base) if base.starts_with("file://") => {
            ReleaseSource::pinned_directory(Path::new(&base["file://".len()..]))
        }
        Some(base) => ReleaseSource::pinned_https(base),
    }
}

fn prepare(options: Options) -> Result<i32> {
    if options.quiesced {
        return Err(Failure::input("quiesced", "--quiesced is for maintenance"));
    }
    let dir = private_dir(&options)?.to_owned();
    let channel = match (&options.version, options.prerelease) {
        (Some(version), _) => Channel::Exact(version.parse()?),
        (None, true) => Channel::Prerelease,
        (None, false) => Channel::Default,
    };
    let (prefix, bootstrap) = Locked::inspect(&prefix(&options)?, HOST)?;
    let (active, legacy) = match bootstrap {
        Bootstrap::Fresh => (None, None),
        Bootstrap::Managed(active) => (Some(active), None),
        Bootstrap::Legacy(legacy) => (None, Some(legacy)),
    };
    let prepared = prepare_selection(&options, &dir, &prefix, &channel, active, legacy.as_ref());
    if legacy.is_some() {
        prepared.map_err(|error| with_alternative(&prefix, error))
    } else {
        prepared
    }
}

fn prepare_selection(
    options: &Options,
    dir: &Path,
    prefix: &Path,
    channel: &Channel,
    active: Option<crate::Active>,
    legacy: Option<&Legacy>,
) -> Result<i32> {
    let default_fresh = options.prefix.is_none() && active.is_none() && legacy.is_none();
    if default_fresh {
        check_fresh_path(prefix, HOST)?;
    }
    let source = source(options)?;
    let mut plan = source.resolve(channel, HOST)?;
    if let Some(legacy) = legacy {
        let current = legacy.tag.version();
        let keep = plan.selected != legacy.tag
            && !matches!(channel, Channel::Exact(_))
            && !plan.selected.cmp_precedence(&legacy.tag).is_gt();
        if options.check {
            println!("Hirsel {current} requires legacy enrollment.");
            if keep {
                println!(
                    "Keeping Hirsel {current} (selected {}).",
                    plan.selected.version()
                );
            } else if plan.selected != legacy.tag {
                println!(
                    "Hirsel {current} → {} is available.",
                    plan.selected.version()
                );
            }
            return Ok(1);
        }
        if options.dry_run {
            println!(
                "Would enroll legacy Hirsel {current} in {}.",
                display_path(prefix)
            );
        }
        if keep {
            println!(
                "Keeping Hirsel {current} (selected {}).",
                plan.selected.version()
            );
            if options.dry_run {
                return Ok(0);
            }
            plan = source.resolve(&Channel::Exact(legacy.tag.clone()), HOST)?;
        } else if options.dry_run && plan.selected == legacy.tag {
            println!("asset {}", plan.asset);
            println!("sha256 {}", plan.sha256);
            return Ok(0);
        }
    }
    let current = active
        .as_ref()
        .map(|active| (&active.tag, active.receipt.archive_sha256));
    let history = active
        .as_ref()
        .map(|active| active.history.clone())
        .unwrap_or_default();
    let status = plan.status(channel, current, &history, options.dry_run)?;
    if let Some(active) = &active {
        active.check_retained(&plan)?;
    }
    let selected = plan.selected.version();
    let shown = display_path(prefix);
    let was = active
        .as_ref()
        .map(|active| active.tag.version().to_string())
        .or_else(|| legacy.map(|legacy| legacy.tag.version().to_string()));
    match (status, &was) {
        (Status::Current, Some(current)) => {
            println!("Hirsel {current} is up to date.");
            return Ok(0);
        }
        (Status::Ahead, Some(current)) => {
            println!("Keeping Hirsel {current} (selected {selected}).");
            return Ok(0);
        }
        _ => {}
    }
    if options.check {
        match &was {
            None => println!("Hirsel {selected} is available to install."),
            Some(current) => println!("Hirsel {current} → {selected} is available."),
        }
        return Ok(1);
    }
    if options.dry_run {
        match &was {
            None => println!("Would install Hirsel {selected} in {shown}."),
            Some(current) => println!("Would install Hirsel {selected} (was {current})."),
        }
        println!("asset {}", plan.asset);
        println!("sha256 {}", plan.sha256);
        return Ok(0);
    }
    let path = match (&active, options.no_modify_path) {
        (Some(active), _) => active.receipt.path.policy,
        (None, true) => PathPolicy::NoModify,
        (None, false) => PathPolicy::Manage,
    };
    let legacy = legacy
        .map(|legacy| {
            let sha256 = if legacy.tag == plan.selected {
                plan.sha256
            } else {
                let old = source.resolve(&Channel::Exact(legacy.tag.clone()), HOST)?;
                download_input(&source, &old, dir, LEGACY_ARCHIVE)?;
                private_file(&dir.join(LEGACY_SUMS), &old.sums)?;
                old.sha256
            };
            Ok(PreparedLegacy {
                installation: legacy.clone(),
                sha256,
            })
        })
        .transpose()?;
    download_input(&source, &plan, dir, ARCHIVE)?;
    let prepared = Prepared {
        v: 1,
        prefix: prefix.to_owned(),
        target: HOST.into(),
        tag: plan.selected.clone(),
        asset: plan.asset.clone(),
        sha256: plan.sha256,
        path,
        default_fresh,
        expect: active.map(|active| active.receipt),
        legacy,
    };
    let mut record = serde_json::to_vec(&prepared).expect("plan serializes");
    record.push(b'\n');
    for (name, bytes) in [
        (PLAN, record),
        (SUMS, plan.sums.clone()),
        (EXPECTED, format!("{}\n", plan.sha256).into_bytes()),
        (READY, Vec::new()),
    ] {
        private_file(&dir.join(name), &bytes)?;
    }
    Ok(0)
}

fn download_input(source: &ReleaseSource, plan: &Plan, dir: &Path, name: &str) -> Result<()> {
    source
        .download(plan, dir, ArchiveLimits::default())?
        .persist_noclobber(dir.join(name))
        .map_err(|error| Failure::filesystem("keep downloaded archive", error.error))?;
    Ok(())
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|error| Failure::filesystem("write prepared plan", error))
}

fn private_input(dir: &Path, name: &str) -> Result<File> {
    let fd = open(
        dir.join(name).as_path(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| Failure::filesystem("open prepared plan", error.into()))?;
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|error| Failure::filesystem("inspect prepared plan", error))?;
    if !meta.is_file()
        || meta.mode() & 0o077 != 0
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return Err(Failure::new(
            Code::UnownedPrefix,
            format!("{name} is not a private prepared file"),
        ));
    }
    Ok(file)
}

fn read_input(dir: &Path, name: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    private_input(dir, name)?
        .take(1 << 20)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::filesystem("read prepared plan", error))?;
    Ok(bytes)
}

fn apply(options: Options, hooks: &dyn Hooks) -> Result<i32> {
    if options.quiesced
        || options.prefix.is_some()
        || options.check
        || options.dry_run
        || options.version.is_some()
        || options.prerelease
        || options.no_modify_path
        || options.asset_base.is_some()
    {
        return Err(Failure::input("arguments", "apply only accepts --dir"));
    }
    let dir = private_dir(&options)?;
    read_input(dir, READY)?;
    let prepared: Prepared = serde_json::from_slice(&read_input(dir, PLAN)?)
        .map_err(|_| Failure::input("dir", "prepared plan is malformed"))?;
    if prepared.v != 1 || prepared.target != HOST || prepared.asset != prepared.tag.asset(HOST) {
        return Err(Failure::input(
            "dir",
            "prepared plan is for a different worker",
        ));
    }
    let outcome = apply_prepared(dir, &prepared, hooks);
    if prepared.legacy.is_some() {
        outcome.map_err(|error| with_alternative(&prepared.prefix, error))
    } else {
        outcome
    }
}

fn apply_prepared(dir: &Path, prepared: &Prepared, hooks: &dyn Hooks) -> Result<i32> {
    let sums = read_input(dir, SUMS)?;
    if checksum(&sums, &prepared.asset, &prepared.tag, HOST)? != prepared.sha256 {
        return Err(Failure::integrity("prepared sums disagree with the plan"));
    }
    let plan = Plan {
        selected: prepared.tag.clone(),
        target: HOST.into(),
        sha256: prepared.sha256,
        asset: prepared.asset.clone(),
        sums,
    };
    let mut archive = private_input(dir, ARCHIVE)?;
    let (locked, enrolled_receipt) = if let Some(legacy) = &prepared.legacy {
        if prepared.expect.is_some() {
            return Err(Failure::input("dir", "legacy plan has an existing receipt"));
        }
        let (locked, receipt) = enroll(dir, &prepared.prefix, &plan, &mut archive, legacy, hooks)?;
        println!(
            "Enrolled legacy Hirsel {} in {}.",
            receipt.version,
            display_path(locked.prefix())
        );
        if legacy.installation.tag == plan.selected {
            println!(
                "To change versions with a historical CLI, run {}",
                crate::install::install_command(locked.prefix())
            );
            return Ok(0);
        }
        (locked, Some(receipt))
    } else {
        if prepared.default_fresh && prepared.expect.is_none() {
            check_fresh_path(&prepared.prefix, HOST)?;
        }
        let locked = Locked::open(&prepared.prefix, HOST, prepared.expect.is_none())?
            .ok_or_else(|| Failure::new(Code::StaleInstall, "the installation disappeared"))?;
        (locked, None)
    };
    let applied = locked
        .apply(
            Request {
                plan: &plan,
                archive: &mut archive,
                installed_by: "install.sh",
                path: prepared.path,
                expect: enrolled_receipt.as_ref().or(prepared.expect.as_ref()),
            },
            hooks,
        )
        .map_err(|error| {
            if enrolled_receipt.is_some() && error.effect == Effect::None {
                error.with_effect(Effect::Committed)
            } else {
                error
            }
        })?;
    report(&applied, &plan.selected, locked.prefix());
    Ok(0)
}

fn enroll(
    dir: &Path,
    prefix: &Path,
    plan: &Plan,
    archive: &mut File,
    legacy: &PreparedLegacy,
    hooks: &dyn Hooks,
) -> Result<(Locked, Receipt)> {
    let original = &legacy.installation;
    let limits = ArchiveLimits::default();
    let scratch = tempfile::Builder::new()
        .prefix("enrollment-")
        .tempdir_in(dir)
        .map_err(fsx::io_failure("create legacy verification stage"))?;
    let scratch_fd = open(scratch.path(), fsx::DIR, Mode::empty())
        .map_err(fsx::fs("open legacy verification stage"))?;
    let mut oldest;
    let legacy_archive = if original.tag == plan.selected {
        if legacy.sha256 != plan.sha256 {
            return Err(Failure::integrity(
                "legacy and selected archive digests disagree",
            ));
        }
        archive
    } else {
        crate::verify_archive(archive, plan.sha256, limits)?;
        let sums = read_input(dir, LEGACY_SUMS)?;
        if checksum(&sums, &original.tag.asset(HOST), &original.tag, HOST)? != legacy.sha256 {
            return Err(Failure::integrity(
                "legacy sums disagree with the prepared plan",
            ));
        }
        oldest = private_input(dir, LEGACY_ARCHIVE)?;
        &mut oldest
    };
    let members = crate::extract(
        legacy_archive,
        legacy.sha256,
        &scratch_fd,
        OsStr::new("tree"),
        limits,
    )?;
    let candidate =
        fsx::open_dir(&scratch_fd, "tree").map_err(fsx::fs("open verified legacy candidate"))?;
    check_contents(&candidate, &members)?;
    original.verify(prefix, &members)?;
    smoke(
        &scratch.path().join("tree"),
        &original.tag.version().to_string(),
        HOST,
    )?;

    let locked = Locked::open_enrollment(prefix, HOST, original, legacy.sha256, hooks)?;
    let receipt = locked.enroll(original, legacy.sha256, &members, hooks)?;
    Ok((locked, receipt))
}

/// Human outcome lines shared by the worker and `hirsel upgrade`.
pub fn report(applied: &Applied, selected: &Tag, prefix: &Path) {
    let selected = selected.version();
    if let Some(Recovery::Completed(tag)) = &applied.recovered {
        println!(
            "Recovered the interrupted installation of Hirsel {}.",
            tag.version()
        );
    }
    match &applied.change {
        Change::Current => println!("Hirsel {selected} is up to date."),
        Change::Installed => println!("Installed Hirsel {selected} in {}.", display_path(prefix)),
        Change::Upgraded(old) => println!("Upgraded Hirsel {} to {selected}.", old.version()),
        Change::Downgraded(old) => println!("Installed Hirsel {selected} (was {}).", old.version()),
    }
    for note in &applied.notes {
        println!("{note}");
    }
}

fn maintenance(options: &Options, verb: &str) -> Result<PathBuf> {
    if !options.quiesced {
        return Err(Failure::input(
            "quiesced",
            format!(
                "{verb} requires --quiesced. Running Hirsel processes can break during maintenance. The writer lock does not stop readers."
            ),
        ));
    }
    if options.dir.is_some()
        || options.check
        || options.dry_run
        || options.version.is_some()
        || options.prerelease
        || options.asset_base.is_some()
    {
        return Err(Failure::input(
            "arguments",
            format!("invalid option for {verb}"),
        ));
    }
    prefix(options)
}

fn prune(options: Options, hooks: &dyn Hooks) -> Result<i32> {
    let prefix = maintenance(&options, "prune")?;
    if options.no_modify_path {
        return Err(Failure::input(
            "arguments",
            "--no-modify-path is for install or uninstall",
        ));
    }
    if let Some(locked) = Locked::open(&prefix, HOST, false)? {
        if crate::launcher::prune_managed(&locked)? {
            return Ok(0);
        }
        let pruned = locked.prune(hooks)?;
        for path in pruned.removed {
            println!("Pruned {}.", shell_quote(&display_path(&path)));
        }
        for path in pruned.kept {
            println!(
                "Kept {} (ownership or contents could not be verified).",
                shell_quote(&display_path(&path))
            );
        }
    }
    Ok(0)
}

fn uninstall(options: Options, hooks: &dyn Hooks) -> Result<i32> {
    let prefix = maintenance(&options, "uninstall")?;
    let Some(locked) = Locked::open(&prefix, HOST, false)? else {
        println!("Hirsel is not installed in {}.", display_path(&prefix));
        return Ok(0);
    };
    let removed = if let Some(removed) = crate::launcher::remove_managed(&locked)? {
        Some(removed)
    } else {
        locked.uninstall(options.no_modify_path, hooks)?
    };
    let Some(removed) = removed else {
        println!(
            "Hirsel is not installed in {}.",
            display_path(locked.prefix())
        );
        return Ok(0);
    };
    println!("Removed Hirsel from {}.", display_path(locked.prefix()));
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
