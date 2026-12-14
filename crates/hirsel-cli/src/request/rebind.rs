use super::{Opt, Request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{CheckProduct, native::NativeOptions};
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

/// A local invocation's directory rebinds, the asset slots an App image delivers beneath
/// its installation root, and an App image's grant ceiling.
pub(super) type Read = (DirRequests, Vec<String>, Option<Vec<String>>);

pub(super) fn read(options: &[Opt]) -> Result<Read, String> {
    let mut dirs = DirRequests::default();
    let mut assets = Vec::new();
    let mut ceiling = None;
    for option in options {
        match option {
            Opt::RebindDir(value) => dirs.add(value)?,
            Opt::AppImageAsset(slot) => assets.push(slot.clone()),
            Opt::AppImageCeiling(text) => {
                ceiling = Some(text.lines().map(str::to_owned).collect());
            }
            _ => {}
        }
    }
    Ok((dirs, assets, ceiling))
}

/// The package's own entry when its manifest grants the program: another entry takes only
/// the grants its parameters ask for. An App image binds only the manifest grants its
/// member's ceiling names, since parameter types alone cannot say which of the package's
/// directories, Loader pools or other valued grants a member's entry is given.
pub(super) fn program_grants(
    command: &str,
    (enabled, ceiling): (bool, Option<&[String]>),
    app: &mut hirsel_pkg::package_dir::PackageDir,
    grants: &mut hirsel_pkg::package_dir::Grants,
) -> Result<Option<DefPath>, String> {
    if enabled && command == "run" && app.program.is_none() {
        return Err("--rebind-dir requires manifest program grants".into());
    }
    if let Some(ceiling) = ceiling {
        app.narrow_program_grants(|grant| {
            ceiling.contains(&hirsel_core_driver::app::grant_text(grant))
        });
    }
    let own = app.program.is_some().then(|| app.entry.clone());
    app.program_grants(command, grants)?;
    Ok(own)
}

pub(super) fn run(
    command: &str,
    (requests, assets): (&DirRequests, &[String]),
    product: &CheckProduct,
    (entry, manifest_entry): (Option<&DefPath>, Option<&DefPath>),
    mut options: Option<&mut Result<NativeOptions, Box<dyn std::error::Error>>>,
) -> Result<Option<DirRebindings>, Box<dyn std::error::Error>> {
    if let (Some(entry), Some(own)) = (entry, manifest_entry)
        && entry != own
        && let Some(Ok(options)) = options.as_deref_mut()
    {
        let decl = product.entry_decl(entry)?;
        hirsel_core_driver::native::recipe_grants::keep_entry_grants(&decl.parameters, options);
    }
    install_assets(assets, product, entry, options.as_deref_mut())?;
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

/// An App image reads each asset slot beneath its installation root, wherever the
/// installation lies and whatever directory it starts from: the slot's `Dir` parameter, by
/// its place among the entry's `Dir` parameters, binds the matching directory grant, and a
/// `ReadOnlyDir` there becomes `InstalledDir("assets/<slot>")`. A grant already naming that
/// directory stays; any other grant refuses, because the image would never read its assets.
fn install_assets(
    slots: &[String],
    product: &CheckProduct,
    entry: Option<&DefPath>,
    options: Option<&mut Result<NativeOptions, Box<dyn std::error::Error>>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use hirsel_core_ids::launch::{installed_dir_path, installed_dir_slot, read_only_dir_path};
    if slots.is_empty() {
        return Ok(());
    }
    let entry = entry.ok_or("an App image asset requires a checked entry")?;
    let Some(Ok(options)) = options else {
        return Ok(());
    };
    let decl = product.entry_decl(entry)?;
    let dirs = decl
        .parameters
        .iter()
        .filter(|p| p.ty == "core@1/core/Dir")
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>();
    for slot in slots {
        let fail = |why: &str| format!("App asset {slot}: {why}");
        let index = dirs
            .iter()
            .position(|name| name == slot)
            .ok_or_else(|| fail(&format!("{entry} has no Dir parameter {slot}")))?;
        let directory = options
            .directories
            .get_mut(index)
            .ok_or_else(|| fail("the parameter has no directory grant"))?;
        let delivered = format!("{}/{slot}", crate::app_bundle::ASSETS);
        if installed_dir_path(directory) == Some(delivered.as_str()) {
            continue;
        }
        if read_only_dir_path(directory).is_none_or(|path| path.starts_with('\0')) {
            return Err(fail(&format!(
                "the parameter's grant is neither ReadOnlyDir nor InstalledDir(\"{delivered}\")"
            ))
            .into());
        }
        *directory = installed_dir_slot(&delivered)?;
    }
    // A kept image is found by its product, not by these slots.
    options.keep_image = false;
    Ok(())
}
