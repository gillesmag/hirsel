//! Process entry point for the standalone toolchain manager.
mod bindings;
mod catalog;
pub use catalog::{Mirror, embedded_release_trust};
mod generations;
pub use generations::compiler_lease;
pub(crate) use generations::observed;
mod maintenance;
pub(crate) use maintenance::remove_managed;
#[cfg(test)]
mod mirror_laws;
mod output;
mod ownership;
mod pin;
mod provenance;
pub use provenance::Provenance;
mod setup;
mod upgrade;

use crate::{
    Code, Digest, Failure, ReleaseSource, Result, Tag, fsx,
    host::HOST,
    install::STATE,
    selection::{self, Invocation, LocalCompiler, Request, Resolution},
};
use rustix::{fd::OwnedFd, fs::Mode, io::Errno};
use std::{
    env,
    ffi::OsStr,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

fn home(launcher: &Path) -> Result<PathBuf> {
    let prefix = env::var_os("HIRSEL_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let bin = launcher.parent()?;
            if bin.file_name()? == STATE && launcher.file_name()?.to_str()?.starts_with("launcher-")
            {
                Some(bin.parent()?.to_owned())
            } else {
                hirsel_dirs::home().map(|home| home.join(".hirsel"))
            }
        })
        .ok_or_else(|| Failure::input("home", "set HIRSEL_HOME or HOME"))?;
    if !prefix.is_absolute() || crate::install::forbidden_prefix(&prefix) {
        return Err(Failure::input(
            "home",
            "HIRSEL_HOME must name a permitted absolute standalone prefix",
        ));
    }
    Ok(prefix)
}

fn state(home: &Path) -> Result<Option<OwnedFd>> {
    let dir = match rustix::fs::open(home, fsx::DIR, Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(Failure::filesystem("open manager home", error.into())),
    };
    fsx::check_owned(&dir, "manager home")?;
    fsx::owned_dir(&dir, STATE, None)
}

fn owns(home: &Path, state: Option<&OwnedFd>) -> Result<bool> {
    if let Some(state) = state {
        if let Some(owner) = fsx::read_record::<crate::Owner>(state, "owner.json")? {
            if owner.v == 2 && crate::install::valid_hex(&owner.install_id, 32) {
                return Ok(true);
            }
            return Err(crate::install::pre_launcher(home));
        }
        if fsx::entries(state)?.iter().any(|(name, _)| name != "lock") {
            return Err(Failure::new(
                Code::UnownedPrefix,
                "prefix contains unowned manager state",
            ));
        }
    }
    let dir = match rustix::fs::open(home, fsx::DIR, Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(false),
        Err(e) => return Err(Failure::filesystem("inspect manager prefix", e.into())),
    };
    fsx::check_owned(&dir, "manager home")?;
    if fsx::entries(&dir)?.iter().any(|(name, _)| name != STATE) {
        return Err(Failure::new(
            Code::UnownedPrefix,
            "prefix contains unowned files; select an empty prefix or use explicit installer enrollment",
        ));
    }
    Ok(false)
}

fn lock(home: &Path, create: bool) -> Result<Option<crate::Locked>> {
    owns(home, state(home)?.as_ref())?;
    let Some(locked) = crate::Locked::open(home, create)? else {
        return Ok(None);
    };
    if !owns(home, Some(locked.state()))? {
        if !create {
            return Ok(None);
        }
        fsx::write_record(
            locked.state(),
            "owner.json",
            &crate::Owner {
                v: 2,
                install_id: fsx::random_hex()?,
            },
        )?;
    }
    Ok(Some(locked))
}

/// Explicit release authority for an invocation. Only the qualification
/// executable takes this from its harness. The production binary binds its
/// root, initial grants and origin below.
pub struct Authority<'a> {
    pub root: &'a [u8; 32],
    pub grants: &'a [u8],
    pub catalog: &'a dyn selection::Catalog,
    pub assets: &'a crate::ReleaseSource,
    pub hooks: &'a dyn crate::Hooks,
    pub provenance: &'a dyn Provenance,
}

impl<'a> Authority<'a> {
    pub(crate) fn production(source: &'a crate::ReleaseSource) -> Self {
        Self {
            root: catalog::ROOT,
            grants: catalog::KEYS,
            catalog: source,
            assets: source,
            hooks: &(),
            provenance: source,
        }
    }

    pub(crate) fn with_assets(&self, assets: &'a ReleaseSource) -> Self {
        Self { assets, ..*self }
    }
}

pub(crate) const DOWNLOAD_BASE: &str = "HIRSEL_DOWNLOAD_BASE";

pub(crate) fn prune_managed(locked: &crate::Locked) -> Result<bool> {
    if fsx::read_record::<crate::Owner>(locked.state(), "owner.json")?.is_some_and(|o| o.v == 2) {
        generations::owned_id(locked.state())?;
        generations::collect(locked, false, true)?;
        return Ok(true);
    }
    Ok(false)
}

/// How far a bootstrap may go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    Check,
    DryRun,
    Apply,
}

pub struct Bootstrap<'a> {
    pub prefix: &'a Path,
    pub channel: &'a crate::Channel,
    /// PATH policy of a fresh prefix. An existing prefix keeps its ledger.
    pub path: crate::PathPolicy,
    pub mode: Extent,
    /// Refuse a fresh prefix that another Hirsel on PATH would shadow.
    pub check_path: bool,
}

pub struct Bootstrapped {
    pub status: crate::Status,
    pub selected: crate::Tag,
    pub asset: String,
    pub sha256: crate::Digest,
    pub prefix: PathBuf,
    pub notes: Vec<String>,
}

/// Put the signed launcher at `bin/hirsel` and make the selected release its
/// default. A prefix of the `current`-link layout is refused unchanged.
/// `Status::Available` after `Extent::Apply` means the prefix changed.
pub fn bootstrap(request: &Bootstrap<'_>, authority: &Authority<'_>) -> Result<Bootstrapped> {
    let (prefix, _) = crate::transaction::physical(request.prefix)?;
    let home = prefix.as_path();
    let offline = env::var_os("HIRSEL_OFFLINE").as_deref() == Some(OsStr::new("1"));
    if crate::install::has_pre_launcher_layout(home)? {
        return Err(crate::install::pre_launcher(home));
    }
    let state = state(home)?;
    owns(home, state.as_ref())?;
    let prior = default_release(state.as_ref())?.map(|d| d.record);
    if request.check_path && prior.is_none() {
        crate::install::check_fresh_path(home, HOST)?;
    }
    let resolve = |selection: catalog::Selection<'_>,
                   state: Option<&OwnedFd>|
     -> Result<selection::Release> {
        match catalog::resolve(home, home, selection, authority, offline, state, &[])? {
            Resolution::Release(release) => Ok(release),
            Resolution::Local(_) => unreachable!("a channel resolves to a release"),
        }
    };
    let channel = request.channel;
    let mut selected = resolve(catalog::Selection::Inspect(channel), state.as_ref())?;
    ownership::asset(&selected)?;
    let status = match prior {
        Some(record)
            if catalog::same_release(
                state.as_ref().expect("default has state"),
                &selected,
                record,
            )? =>
        {
            crate::Status::Current
        }
        Some(_) => {
            let public = crate::display_path(&home.join("bin/hirsel"));
            return Err(Failure {
                next: vec![format!("{} upgrade", crate::install::shell_quote(&public))],
                ..Failure::new(Code::StaleInstall, "prefix already has another default")
            });
        }
        None if request.mode == Extent::DryRun => crate::Status::Planned,
        None => crate::Status::Available,
    };
    let mut notes = Vec::new();
    if request.mode == Extent::Apply {
        let state = self::state(home)?;
        selected = resolve(catalog::Selection::Bootstrap(channel), state.as_ref())?;
        ownership::bootstrap(home, &selected, authority, offline)?;
        let locked = lock(home, false)?
            .ok_or_else(|| Failure::new(Code::StaleInstall, "manager home disappeared"))?;
        notes = crate::path::reconcile(
            locked.dir(),
            locked.state(),
            locked.prefix(),
            Some(request.path),
        )?;
    }
    Ok(Bootstrapped {
        status,
        asset: generations::plan(&selected).asset,
        sha256: selected.archive,
        selected: selected.tag,
        prefix,
        notes,
    })
}

/// Use the managed compiler for the one published tag with this numeric core.
/// Git refs only locate candidates; the signed release catalog and the normal
/// generation installer authenticate the compiler. Keep the generation leased
/// until the caller has finished using it.
pub fn with_tagged_compiler<T>(
    core: (u32, u32, u32),
    use_compiler: impl FnOnce(&Tag, &Path, Digest) -> Result<T>,
) -> Result<T> {
    if env::var_os("HIRSEL_OFFLINE").as_deref() == Some(OsStr::new("1")) {
        return Err(Failure::new(
            Code::ReleaseMissing,
            "published toolchain tag discovery is unavailable offline",
        ));
    }
    let source = ReleaseSource::published();
    let mirror = download_mirror()?;
    let authority = Authority::production(&source).with_assets(mirror.as_ref().unwrap_or(&source));
    let (major, minor, patch) = core;
    let name = format!("{major}.{minor}.{patch}");
    let (body, length) = source.get(
        &format!("https://api.github.com/repos/hirsel-lang/hirsel/git/matching-refs/tags/v{name}"),
        "toolchain tag discovery",
    )?;
    let refs = crate::transport::metadata(body, length, 1 << 20, "toolchain tag discovery")?;
    let executable = env::current_exe().map_err(fsx::io_failure("locate compiler"))?;
    with_tagged_compiler_at(&authority, &executable, core, &refs, use_compiler)
}

/// Explicit release authority and discovery bytes for the qualification harness.
/// The tag list is only a locator; it cannot authorize a release.
pub fn with_tagged_compiler_at<T>(
    authority: &Authority<'_>,
    executable: &Path,
    core: (u32, u32, u32),
    refs: &[u8],
    use_compiler: impl FnOnce(&Tag, &Path, Digest) -> Result<T>,
) -> Result<T> {
    let tag = exact_core_tag(refs, core)?.ok_or_else(|| {
        let (major, minor, patch) = core;
        Failure::new(
            Code::ReleaseMissing,
            format!("no tagged Hirsel release for {major}.{minor}.{patch}"),
        )
    })?;
    let home = home(executable)?;
    let state = state(&home)?;
    let selector = crate::Channel::Exact(tag);
    let Resolution::Release(release) = catalog::resolve(
        &home,
        executable,
        catalog::Selection::Bootstrap(&selector),
        authority,
        false,
        state.as_ref(),
        &[],
    )?
    else {
        unreachable!()
    };
    let _lease = generations::ensure(&home, &release, false, authority)?;
    use_compiler(&release.tag, &release.root.join("hirsel"), release.record)
}

fn exact_core_tag(bytes: &[u8], core: (u32, u32, u32)) -> Result<Option<Tag>> {
    #[derive(serde::Deserialize)]
    struct GitRef {
        #[serde(rename = "ref")]
        name: String,
    }
    let refs: Vec<GitRef> = serde_json::from_slice(bytes)
        .map_err(|_| Failure::integrity("invalid published toolchain tag list"))?;
    let mut found = None;
    for reference in refs {
        let Some(tag) = reference
            .name
            .strip_prefix("refs/tags/")
            .and_then(|tag| Tag::try_from(tag.to_owned()).ok())
        else {
            continue;
        };
        let version = tag.version();
        if (version.major, version.minor, version.patch)
            != (core.0.into(), core.1.into(), core.2.into())
            || crate::statements::Class::of_tag(&tag).is_rolling()
            || !version.build.is_empty()
        {
            continue;
        }
        if found.as_ref().is_some_and(|existing| *existing != tag) {
            return Err(Failure::integrity(
                "more than one tagged Hirsel release has the declared core",
            ));
        }
        found = Some(tag);
    }
    Ok(found)
}

#[cfg(test)]
#[test]
fn tag_discovery_uses_one_exact_non_rolling_core() {
    let refs = br#"[{"ref":"refs/tags/v0.5.01"},{"ref":"refs/tags/v0.5.10"},
        {"ref":"refs/tags/v0.5.1-nightly.20261207.g1234567"},
        {"ref":"refs/tags/v0.5.1-preview.2"}]"#;
    assert_eq!(
        exact_core_tag(refs, (0, 5, 1))
            .unwrap()
            .unwrap()
            .canonical(),
        "v0.5.1-preview.2"
    );
    assert!(exact_core_tag(refs, (0, 5, 2)).unwrap().is_none());
    assert!(
        exact_core_tag(
            br#"[{"ref":"refs/tags/v0.5.1"},{"ref":"refs/tags/v0.5.1-pre"}]"#,
            (0, 5, 1)
        )
        .is_err()
    );
}

pub fn run() -> Result<i32> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mirror = match download_mirror() {
        Ok(mirror) => mirror,
        Err(error) => return startup_json_failure(&args, &error).ok_or(error),
    };
    let published = crate::ReleaseSource::published();
    let authority =
        Authority::production(&published).with_assets(mirror.as_ref().unwrap_or(&published));
    run_with(&authority, args)
}

fn download_mirror() -> Result<Option<ReleaseSource>> {
    env::var_os(DOWNLOAD_BASE)
        .map(|base| ReleaseSource::mirror(&base, DOWNLOAD_BASE))
        .transpose()
}

/// Emit a structured v2 `Envelope` (or `StreamRecord::end` for streaming commands) on startup
/// failure when the invocation requests `--json`. Returns `Some(exit)` if emitted.
pub fn startup_json_failure<T: AsRef<std::ffi::OsStr>>(
    args: &[T],
    failure: &Failure,
) -> Option<i32> {
    let (command, stream) = hirsel_cli_args::render::detect_json_invocation(args)?;
    let mut contract = hirsel_cli_args::default_contract(&command);
    if contract == hirsel_envelope::ContractMode::Submit
        && args
            .iter()
            .map(AsRef::as_ref)
            .take_while(|arg| *arg != "--")
            .any(|arg| arg == "--dry-run" || arg == "--plan")
    {
        contract = hirsel_envelope::ContractMode::Plan;
    }
    let mut env: hirsel_envelope::Envelope<serde_json::Value> =
        hirsel_envelope::Envelope::ok(command.clone(), contract, None);
    env.outcome = hirsel_envelope::Outcome::new("Observed", failure.effect.envelope_effect());
    if failure.code != Code::InvalidInput {
        env.target = Some(serde_json::json!(crate::host::HOST));
    }
    let (mut refusal, mut diagnostics, next) = failure.to_envelope_parts();
    if hirsel_cli_args::exits::is_registry(&command) {
        let (code, exit_class, retry) = match failure.code {
            Code::InvalidInput | Code::UnsupportedInlineToolchain | Code::StaleInstall => (
                refusal.code,
                hirsel_envelope::ExitClass::Invalid,
                hirsel_envelope::RetryPolicy::None,
            ),
            Code::IntegrityFailure => (
                hirsel_envelope::RefusalCode::RegistryTrust,
                hirsel_envelope::ExitClass::Trust,
                hirsel_envelope::RetryPolicy::None,
            ),
            Code::Busy | Code::Unavailable => (
                hirsel_envelope::RefusalCode::RegistryBusy,
                hirsel_envelope::ExitClass::Transient,
                hirsel_envelope::RetryPolicy::After { after_seconds: 1 },
            ),
            _ => (
                refusal.code,
                hirsel_envelope::ExitClass::Negative,
                hirsel_envelope::RetryPolicy::None,
            ),
        };
        refusal.code = code;
        refusal.exit_class = exit_class;
        refusal.retry = retry;
        if let Some(first) = diagnostics.first_mut() {
            first.code = code;
        }
    }
    env.fail(refusal, diagnostics);
    env.next = next;
    let exit = if stream {
        hirsel_cli_args::render::emit_stream_end(serde_json::json!({"command": command}), &mut env)
    } else {
        hirsel_cli_args::render::emit_json(&mut env)
    };
    Some(exit)
}

pub fn run_with(authority: &Authority<'_>, arguments: Vec<std::ffi::OsString>) -> Result<i32> {
    let executable = env::current_exe().map_err(fsx::io_failure("locate launcher"))?;
    run_at(authority, &executable, arguments)
}

pub fn run_at(
    authority: &Authority<'_>,
    executable: &Path,
    arguments: Vec<std::ffi::OsString>,
) -> Result<i32> {
    let raw_arguments = arguments.clone();
    let cwd = env::current_dir().map_err(fsx::io_failure("locate invocation directory"))?;
    let invocation =
        match Invocation::parse(&cwd, arguments, env::var_os("HIRSEL_OFFLINE").as_deref()) {
            Ok(invocation) => invocation,
            Err(error) => {
                if let Some(code) = startup_json_failure(&raw_arguments, &error) {
                    return Ok(code);
                }
                return Err(error);
            }
        };
    let args = &invocation.arguments;
    let first = args.first().and_then(|arg| arg.to_str());
    let is_show = first == Some("toolchain") && args.get(1).is_some_and(|arg| arg == "show");
    let setup = setup::command(args);
    let contract = if first == Some("upgrade") {
        upgrade::contract(args)
    } else {
        setup.map_or(hirsel_envelope::ContractMode::Read, |(_, contract)| {
            contract
        })
    };
    if first == Some("launcher")
        && args.get(1).is_some_and(|arg| arg == "run")
        && let Some(code) = run_image(&invocation)?
    {
        return Ok(code);
    }
    let result = home(executable).and_then(|home| {
        if first == Some("upgrade") {
            upgrade::run(&home, executable, &invocation, authority, contract)
        } else {
            dispatch(&home, executable, &invocation, authority).map(|()| 0)
        }
    });
    match result {
        Err(error)
            if (is_show || first == Some("upgrade") || setup.is_some())
                && args.iter().any(|arg| arg == "--json") =>
        {
            let command = match setup {
                Some((command, _)) => command,
                None if is_show => "toolchain show",
                None => "upgrade",
            };
            Ok(output::failure(command, contract, &error))
        }
        Err(error) => {
            if let Some(code) = startup_json_failure(&raw_arguments, &error) {
                return Ok(code);
            }
            Err(error)
        }
        other => other,
    }
}

/// `launcher run IMAGE [-- arguments...]` needs no toolchain and no manager
/// home: the launcher supplies the image's host services itself. `None` when
/// the image designates a compiler worker, which only a selected toolchain is.
fn run_image(invocation: &Invocation) -> Result<Option<i32>> {
    let request = match parse(&invocation.arguments)? {
        hirsel_cli_args::Action::Help(command) => {
            print!("{}", hirsel_cli_args::help(command));
            return Ok(Some(0));
        }
        hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Simple(request)) => request,
        _ => return Err(Failure::input("arguments", "expected launcher run IMAGE")),
    };
    let image = request
        .positional
        .ok_or_else(|| Failure::input("image", "launcher run requires IMAGE"))?;
    let image = invocation.directory.join(image);
    let failure = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::InvalidInput => Failure::input("image", error.to_string()),
        _ => Failure::filesystem("run image", error),
    };
    if hirsel_launch::services(&image).map_err(failure)?.compiler {
        return Ok(None);
    }
    hirsel_launch::run(&image, request.arguments.into_iter().map(Into::into))
        .map(Some)
        .map_err(failure)
}

fn parse(arguments: &[std::ffi::OsString]) -> Result<hirsel_cli_args::Action> {
    let utf8 = arguments
        .iter()
        .map(|word| {
            word.to_str()
                .map(str::to_owned)
                .ok_or_else(|| Failure::input("arguments", "invalid UTF-8 argument"))
        })
        .collect::<Result<Vec<_>>>()?;
    hirsel_cli_args::parse_detailed(utf8).map_err(|error| {
        let field = match error {
            hirsel_cli_args::ParseError::Duplicate { option, .. } => option.trim_start_matches('-'),
            _ => "arguments",
        };
        Failure::input(field, error.into_detail())
    })
}

fn dispatch(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
) -> Result<()> {
    let args: Vec<_> = invocation.arguments.iter().map(|s| s.as_os_str()).collect();
    let manager = args.first() == Some(&OsStr::new("toolchain"));
    let sub = if manager {
        args.get(1).and_then(|arg| arg.to_str())
    } else {
        None
    };
    // Preserve physical override paths as OS strings.
    if sub == Some("override")
        && matches!(args.get(2).and_then(|w| w.to_str()), Some("set" | "unset"))
        && !args.iter().any(|arg| *arg == "--help" || *arg == "-h")
    {
        return bindings::change(home, &invocation.directory, executable, &args[2..]);
    }
    let request = if manager {
        match parse(&invocation.arguments)? {
            hirsel_cli_args::Action::Help(command) => {
                print!("{}", hirsel_cli_args::help(command));
                return Ok(());
            }
            hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Toolchain(request)) => {
                Some(request)
            }
            _ => return Err(Failure::input("arguments", "expected toolchain command")),
        }
    } else {
        None
    };
    if sub == Some("setup") {
        let options = request.as_ref().map_or(&[][..], |r| r.options.as_slice());
        return setup::run(home, executable, invocation, authority, options);
    }
    let state = state(home)?;
    let default = default_release(state.as_ref())?.map(|d| d.record);
    if manager && matches!(sub, Some("list" | "gc")) {
        let Some(dir) = state.as_ref() else {
            return Ok(());
        };
        if sub == Some("list") && args.len() == 2 {
            for generation in generations::list(dir)? {
                let path = generation.path(home);
                if path.is_dir() {
                    println!("{}", path.display());
                }
            }
            return Ok(());
        }
        let dry = args[2..] == [OsStr::new("--dry-run")];
        if sub != Some("gc") || args.len() != 2 && !dry {
            return Err(Failure::input(
                "arguments",
                "use toolchain list or toolchain gc [--dry-run]",
            ));
        }
        let locked = lock(home, false)?
            .ok_or_else(|| Failure::new(Code::StaleInstall, "manager home disappeared"))?;
        return generations::collect(&locked, dry, false);
    }
    if sub == Some("self-update") {
        if args.len() != 2 {
            return Err(Failure::input("arguments", "use toolchain self-update"));
        }
        ownership::check_owner(home, executable)?;
        let Resolution::Release(release) = catalog::resolve(
            home,
            executable,
            catalog::Selection::Bootstrap(&crate::Channel::Default),
            authority,
            invocation.offline,
            state.as_ref(),
            &[],
        )?
        else {
            unreachable!()
        };
        return ownership::update(home, executable, &release, invocation.offline, authority);
    }
    let manifest = if sub == Some("pin") {
        Some(pin::Manifest::find(&invocation.directory)?)
    } else {
        None
    };
    let winner = if matches!(sub, Some("install" | "default" | "pin")) {
        let request = request.as_ref().expect("manager request");
        let selector = match (
            request.positional.as_deref(),
            request
                .options
                .contains(&hirsel_cli_args::ToolchainOption::PinUpdate),
            &manifest,
        ) {
            (Some(spec), false, _) => spec.parse()?,
            (None, true, Some(manifest)) => manifest
                .previous
                .as_ref()
                .ok_or_else(|| Failure::input("toolchain", "project has no pin to refresh"))?
                .request
                .clone(),
            _ => {
                return Err(Failure::input(
                    "arguments",
                    "expected one selector or pin --update",
                ));
            }
        };
        if manifest.is_some()
            && let selection::Selector::Exact(tag) = &selector
        {
            catalog::check_pin_floor(tag)?;
        }
        selection::Winner {
            source: selection::Source::Argument,
            request: Request::Published(selector),
        }
    } else {
        let overrides = bindings::read(state.as_ref(), &invocation.directory)?;
        selection::discover(
            invocation,
            env::var_os("HIRSEL_TOOLCHAIN").as_deref(),
            &overrides,
            default,
        )?
    };
    let resolution = match &winner.request {
        Request::Local {
            path,
            expect_commit,
        } => LocalCompiler::inspect(path, executable, expect_commit.as_deref())
            .map(Resolution::Local),
        _ => catalog::resolve(
            home,
            executable,
            catalog::Selection::Project(&winner),
            authority,
            invocation.offline,
            state.as_ref(),
            &[],
        ),
    };
    if sub == Some("show") {
        if args.len() != 2 && args[2..] != [OsStr::new("--json")] {
            return Err(Failure::input("arguments", "use toolchain show [--json]"));
        }
        return output::show(home, state.as_ref(), &winner, resolution, args.len() == 3);
    }
    let resolution = resolution?;
    if let Some(manifest) = manifest {
        let Resolution::Release(release) = &resolution else {
            unreachable!()
        };
        let Request::Published(selector) = &winner.request else {
            unreachable!()
        };
        catalog::check_pin_floor(&release.tag)?;
        let locked = lock(home, true)?.expect("created manager home");
        catalog::recheck(&locked, authority, release)?;
        catalog::remember(&locked, &release.tag, release.record, &release.envelope)?;
        drop(locked);
        return manifest.write(&selector.to_string(), release);
    }
    let mut lease = None;
    let mut command = match resolution {
        Resolution::Local(local) => {
            if manager {
                return Err(Failure::input(
                    "toolchain",
                    "this command requires a managed release",
                ));
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "the launcher runs the toolchain in the caller's own session"
            )]
            let mut command = Command::new(&local.executable);
            command.env(
                "HIRSEL_TOOLCHAIN",
                local.product.as_ref().unwrap_or(&local.executable),
            );
            command
        }
        Resolution::Release(release) => {
            if manager && !matches!(sub, Some("install" | "default" | "keep" | "unkeep")) {
                return Err(Failure::input("toolchain", "unknown manager command"));
            }
            let dir = generations::ensure(home, &release, invocation.offline, authority)?;
            match sub {
                Some("install") => return Ok(()),
                Some("default") => return activate(home, &release, default, authority),
                Some(verb @ ("keep" | "unkeep")) if args.len() == 2 => {
                    let locked = lock(home, false)?.ok_or_else(|| {
                        Failure::new(Code::StaleInstall, "manager home disappeared")
                    })?;
                    return generations::keep(&locked, &release, verb == "keep");
                }
                Some(_) => return Err(Failure::input("arguments", "invalid manager arguments")),
                None => (),
            }
            // All compiler descendants inherit this open file description.
            // Closing our Rust handle after a failed exec releases the lease.
            rustix::io::fcntl_setfd(&dir, rustix::io::FdFlags::empty())
                .map_err(fsx::fs("inherit generation lease"))?;
            lease = Some(dir);
            #[expect(
                clippy::disallowed_methods,
                reason = "the launcher runs the toolchain in the caller's own session"
            )]
            let mut command = Command::new(release.root.join("hirsel"));
            command.env("HIRSEL_TOOLCHAIN", format!("record:{}", release.record));
            command
        }
    };
    let selected_by = match &winner.source {
        selection::Source::Argument => "+SPEC".into(),
        selection::Source::Environment => "HIRSEL_TOOLCHAIN".into(),
        selection::Source::Override(dir) => format!("private override at {}", dir.display()),
        selection::Source::Project(manifest) => format!("project:{}", manifest.display()),
        selection::Source::Default => "default".into(),
    };
    let error = command
        .env("HIRSEL_COMPILER_SELECTED_BY", selected_by)
        .current_dir(&invocation.directory)
        .args(&invocation.arguments)
        .exec();
    drop(lease);
    Err(Failure::filesystem("exec selected compiler", error))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultRelease {
    record: crate::Digest,
    previous: Option<crate::Digest>,
}

fn default_release(state: Option<&OwnedFd>) -> Result<Option<DefaultRelease>> {
    state
        .map(|dir| fsx::read_record(dir, "default.json"))
        .transpose()
        .map(Option::flatten)
}

fn activate(
    home: &Path,
    release: &selection::Release,
    expected: Option<crate::Digest>,
    authority: &Authority<'_>,
) -> Result<()> {
    let locked = lock(home, false)?
        .ok_or_else(|| Failure::new(Code::StaleInstall, "manager home disappeared"))?;
    catalog::recheck(&locked, authority, release)?;
    let previous = default_release(Some(locked.state()))?.map(|d| d.record);
    if previous == Some(release.record) {
        return Ok(());
    }
    if previous != expected {
        return Err(Failure::new(
            Code::StaleInstall,
            "default changed during resolution",
        ));
    }
    generations::verify_retained(&locked, release)?;
    authority
        .hooks
        .before(crate::Barrier::Commit)
        .map_err(fsx::io_failure("activate default"))?;
    let result = fsx::write_record(
        locked.state(),
        "default.json",
        &DefaultRelease {
            record: release.record,
            previous,
        },
    );
    if let Err(failure) = result {
        let effect = match default_release(Some(locked.state())) {
            Ok(Some(d)) if d.record == release.record => crate::Effect::Committed,
            Ok(_) => crate::Effect::None,
            Err(_) => crate::Effect::Unknown,
        };
        return Err(failure.with_effect(effect));
    }
    authority.hooks.after(crate::Barrier::Commit);
    Ok(())
}
