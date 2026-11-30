use super::{Authority, activate, catalog, default_release, generations, output, ownership, state};
use crate::{
    Channel, Code, Failure, Result, Status, UpgradeFacts,
    selection::{Invocation, Request, Resolution, Source, Winner},
};
use hirsel_cli_args::{Action, UpgradeOption as Opt};
use serde_json::json;
use std::{ffi::OsString, path::Path};

pub(super) fn contract(args: &[OsString]) -> &'static str {
    if args.iter().any(|w| w == "--check") {
        "read"
    } else if args.iter().any(|w| w == "--dry-run") {
        "plan"
    } else {
        "submit"
    }
}

pub(super) fn run(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
    contract: &str,
) -> Result<i32> {
    let request = match super::parse(&invocation.arguments)? {
        Action::Help(command) => {
            print!("{}", hirsel_cli_args::help(command));
            return Ok(0);
        }
        Action::Invoke(hirsel_cli_args::Invocation::Upgrade(request)) => request,
        _ => unreachable!(),
    };
    let flags = &request.options;
    let check = flags.contains(&Opt::UpgradeCheck);
    let dry = flags.contains(&Opt::UpgradeDryRun);
    if check && dry {
        return Err(Failure::input(
            "mode",
            "--check and --dry-run are mutually exclusive",
        ));
    }
    let tag = flags.iter().find_map(|f| match f {
        Opt::UpgradeVersion(v) => Some(v),
        _ => None,
    });
    let channel = match (tag, flags.contains(&Opt::UpgradePrerelease)) {
        (Some(_), true) => {
            return Err(Failure::input(
                "version",
                "--version and --prerelease are mutually exclusive",
            ));
        }
        (Some(tag), false) => Channel::Exact(tag.parse()?),
        (None, true) => Channel::Prerelease,
        (None, false) => Channel::Default,
    };
    ownership::check_owner(home, executable)?;
    let state = state(home)?;
    let default = default_release(state.as_ref())?
        .ok_or_else(|| Failure::new(Code::StaleInstall, "no default toolchain"))?
        .record;
    let winner = Winner {
        source: Source::Default,
        request: Request::Record(default),
    };
    let resolve = |selection, offline| -> Result<_> {
        match catalog::resolve(
            home,
            executable,
            selection,
            authority,
            offline,
            state.as_ref(),
        )? {
            Resolution::Release(release) => Ok(release),
            _ => unreachable!(),
        }
    };
    let active = resolve(catalog::Selection::Project(&winner), true)?;
    let _active_lease = generations::lease(home, state.as_ref(), &active)?
        .ok_or_else(|| Failure::new(Code::StaleInstall, "default generation is missing"))?;
    let selected = resolve(
        if check || dry {
            catalog::Selection::Inspect(&channel)
        } else {
            catalog::Selection::Bootstrap(&channel)
        },
        invocation.offline,
    )?;
    let plan = generations::plan(&selected);
    let retained = generations::lease(home, state.as_ref(), &selected)?;
    let status = plan.status(
        &channel,
        Some((&active.tag, active.archive)),
        &Default::default(),
        dry,
    )?;
    let facts = UpgradeFacts {
        status,
        current: Some(active.tag.version()),
        selected: selected.tag.version(),
        channel: channel.name(),
        prefix: Some(home.into()),
        asset: &plan.asset,
        sha256: selected.archive,
    };
    let mut result = json!(facts);
    let (exit, outcome, effect, message) = match status {
        Status::Available if !check => {
            let _lease = if let Some(lease) = retained {
                lease
            } else {
                generations::ensure(home, &selected, invocation.offline, authority)?
            };
            activate(home, &selected, Some(default), authority)?;
            let change = if selected.tag.cmp_precedence(&active.tag).is_lt() {
                "downgraded"
            } else {
                "upgraded"
            };
            result["status"] = change.into();
            result["notes"] = json!([]);
            (
                0,
                "Installed",
                "committed",
                format!("Hirsel {change} to {}.", facts.selected),
            )
        }
        Status::Available => (
            1,
            "Observed",
            "none",
            format!(
                "Hirsel {} → {} is available.",
                active.tag.version(),
                facts.selected
            ),
        ),
        Status::Planned => (
            0,
            "Planned",
            "none",
            format!(
                "Would install Hirsel {} (was {}).\nasset {}\nsha256 {}\nprefix {}",
                facts.selected,
                active.tag.version(),
                plan.asset,
                selected.archive,
                home.display()
            ),
        ),
        Status::Current => (
            0,
            "Observed",
            "none",
            format!("Hirsel {} is up to date.", facts.selected),
        ),
        Status::Ahead => (
            0,
            "Observed",
            "none",
            format!(
                "Keeping Hirsel {} (selected {}).",
                active.tag.version(),
                facts.selected
            ),
        ),
    };
    if flags.contains(&Opt::Json) {
        println!(
            "{}",
            output::finite("upgrade", contract, exit, outcome, effect, result, None)
        );
    } else {
        println!("{message}");
    }
    Ok(exit)
}
