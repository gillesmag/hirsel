use super::{Authority, activate, catalog, default_release, generations, output, ownership, state};
use crate::{
    Channel, Code, Failure, Result, Status, UpgradeFacts,
    selection::{Invocation, Request, Resolution, Source, Winner},
};
use hirsel_cli_args::{Action, UpgradeOption as Opt};
use hirsel_envelope::{ContractMode, Effect, Outcome};
use serde_json::json;
use std::{ffi::OsString, path::Path};

pub(super) fn contract(args: &[OsString]) -> ContractMode {
    if args.iter().any(|w| w == "--check") {
        ContractMode::Read
    } else if args.iter().any(|w| w == "--dry-run") {
        ContractMode::Plan
    } else {
        ContractMode::Submit
    }
}

pub(super) fn run(
    home: &Path,
    executable: &Path,
    invocation: &Invocation,
    authority: &Authority<'_>,
    contract: ContractMode,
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
    let named = flags.iter().find_map(|f| match f {
        Opt::UpgradeChannel(name) => Some(name.as_str()),
        _ => None,
    });
    let channel = Channel::select(tag.map(String::as_str), named)?;
    let launcher = ownership::check_owner(home, executable)?;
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
            &[],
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
    let status = plan.status(&channel, Some((&active.tag, active.archive)), dry)?;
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
                if !invocation.offline && ownership::asset(&selected)?.1 != launcher {
                    ownership::image(authority, &selected, false)?;
                }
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
                Effect::Committed,
                format!("Hirsel {change} to {}.", facts.selected),
            )
        }
        Status::Available => (
            1,
            "Observed",
            Effect::None,
            format!(
                "Hirsel {} → {} is available.",
                active.tag.version(),
                facts.selected
            ),
        ),
        Status::Planned => (
            0,
            "Planned",
            Effect::None,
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
            Effect::None,
            format!("Hirsel {} is up to date.", facts.selected),
        ),
        Status::Ahead => (
            0,
            "Observed",
            Effect::None,
            format!(
                "Keeping Hirsel {} (selected {}).",
                active.tag.version(),
                facts.selected
            ),
        ),
    };
    if flags.contains(&Opt::Json) {
        if exit == 0 {
            output::emit_ok("upgrade", contract, Outcome::new(outcome, effect), result);
        } else {
            output::emit_upgrade_available(contract, result, message);
        }
    } else {
        println!("{message}");
    }
    Ok(exit)
}
