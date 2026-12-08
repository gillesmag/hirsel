//! Run the installed controller, its operator client or the simulator, or build an
//! explicitly selected Fleet package.
use crate::request::{Launch, Outcome};
use crate::toolchain;
use hirsel_cli_args::{CompilerOption as Opt, FleetOption, Request};
use hirsel_host_tools::compiler_executable;

pub(crate) fn prepare(
    invocation: &mut Request<Opt>,
) -> Result<Option<Launch>, Box<dyn std::error::Error>> {
    let json = invocation.options.contains(&Opt::Json)
        || invocation.options.contains(&Opt::FleetPlacement);
    let mut forwarded = Vec::new();
    let mut kept = Vec::new();
    let mut has_limit = false;
    for opt in std::mem::take(&mut invocation.options) {
        match opt {
            Opt::FleetHosts(v) => {
                let n: u64 = v.parse().map_err(|_| "--hosts expects a positive u64")?;
                if n == 0 {
                    return Err("--hosts must be positive".into());
                }
                forwarded.push("--hosts".to_owned());
                forwarded.push(v);
            }
            Opt::FleetScript(v) => {
                forwarded.push("--script".to_owned());
                forwarded.push(v);
            }
            Opt::FleetRounds(v) => {
                let n: u64 = v.parse().map_err(|_| "--rounds expects a positive u64")?;
                if n == 0 {
                    return Err("--rounds must be positive".into());
                }
                forwarded.push("--rounds".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPlaces(v) => {
                let n: u64 = v.parse().map_err(|_| "--places expects a positive u64")?;
                if n == 0 {
                    return Err("--places must be positive".into());
                }
                forwarded.push("--places".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPartitions(v) => {
                let n: u64 = v
                    .parse()
                    .map_err(|_| "--partitions expects a positive u64")?;
                if n == 0 {
                    return Err("--partitions must be positive".into());
                }
                forwarded.push("--partitions".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPlacement => {
                forwarded.push("--placement".to_owned());
            }
            Opt::Json => {
                forwarded.push("--json".to_owned());
            }
            Opt::Setting(ref setting) if setting.starts_with("build.root_limit=") => {
                has_limit = true;
                kept.push(opt);
            }
            other => kept.push(other),
        }
    }
    invocation.arguments.extend(forwarded);
    if invocation.positional.is_none() {
        let installed = toolchain::require_installation(
            &compiler_executable()?,
            "fleet sim",
            ", or pass a package directory",
        )?;
        if !kept.is_empty() {
            return Err("fleet sim build options require an explicit package directory".into());
        }
        let helper = toolchain::installed_input(installed.libexec("fleet_sim"), "fleet simulator")?;
        return Ok(Some(Launch {
            image: helper.clone(),
            argv: std::iter::once(helper.into_os_string())
                .chain(invocation.arguments.drain(..).map(Into::into))
                .collect(),
            env: Vec::new(),
            mode: crate::tape_cli::outputs::Mode::Run,
            keep: None,
            json_helper: json
                .then_some(("fleet sim", hirsel_cli_args::default_contract("fleet sim"))),
        }));
    }
    if json {
        kept.push(Opt::Json);
    }
    if !has_limit {
        kept.push(Opt::Setting("build.root_limit=536870912".to_owned()));
    }
    kept.push(Opt::Entry("hirsel.ai/fleet@1/fleet_sim/main".to_owned()));
    for grant in ["Clock", "Tasks", "Stdout", "Stderr"] {
        kept.push(Opt::Grant(grant.to_owned()));
    }
    invocation.options = kept;
    Ok(None)
}

fn valid_domain(label: &str) -> bool {
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && alnum(bytes[0])
        && bytes
            .iter()
            .all(|&b| alnum(b) || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn fleet_invite_domain_bytes() {
        for label in ["a", "0", "0a-._z", &"z".repeat(63)] {
            assert!(super::valid_domain(label));
        }
        for label in [
            "",
            "-a",
            ".a",
            "_a",
            "A",
            "a/b",
            "é",
            "a\0b",
            &"z".repeat(64),
        ] {
            assert!(!super::valid_domain(label));
        }
    }
}

/// `fleet control`, `status`, `drain`, `invite` and `revoke`: enter the state
/// directory, which the installed helpers' grants name as their working directory, and
/// run the helper.
pub(crate) fn controller(
    invocation: Request<FleetOption>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if hirsel_core_driver::working_sets::serving() {
        return Err("a resident compiler serves check, build, run and test requests only".into());
    }
    if invocation.command.name == "fleet dev" {
        crate::fleet_dev::run(invocation)?;
        return Ok(Outcome::Exit(0));
    }
    let name = invocation.command.name;
    let (mut state, mut listen, mut wait, mut json) = (None, None, None, false);
    let mut founder = false;
    let mut expiry = None;
    let mut failure_domain = None;
    let mut place = None;
    for option in invocation.options {
        match option {
            FleetOption::FleetState(dir) => state = Some(dir),
            FleetOption::FleetListen(addr) => listen = Some(addr),
            FleetOption::FleetFounder => founder = true,
            FleetOption::FleetPlace(id) => place = Some(id),
            FleetOption::FleetFailureDomain(label) => {
                if !valid_domain(&label) {
                    return Err("--failure-domain expects [a-z0-9][a-z0-9._-]{0,62}".into());
                }
                failure_domain = Some(label);
            }
            FleetOption::FleetExpiry(ms) => expiry = Some(ms),
            FleetOption::Wait(limit) => wait = Some(Some(limit)),
            FleetOption::WaitErased => wait = Some(None),
            FleetOption::Json => json = true,
            FleetOption::FleetNodes(_)
            | FleetOption::FleetPort(_)
            | FleetOption::FleetStoreShareBytes(_)
            | FleetOption::FleetHandlerBytes(_)
            | FleetOption::FleetMaxConnections(_)
            | FleetOption::FleetNoFsync => {
                return Err(format!("{name} does not accept fleet dev options").into());
            }
        }
    }
    let state = state.ok_or_else(|| format!("{name} requires --state DIR"))?;
    let (helper, input, arguments) = match name {
        "fleet control" => {
            let listen = listen.ok_or("fleet control requires --listen IP:PORT")?;
            listen
                .parse::<std::net::SocketAddr>()
                .map_err(|_| "--listen expects IP:PORT")?;
            ("fleet_control", "fleet controller", vec![listen])
        }
        "fleet status" => {
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec!["status".to_owned(), format.to_owned()],
            )
        }
        "fleet restore-source" => {
            let place = place.ok_or("fleet restore-source requires --place P")?;
            place
                .parse::<std::num::NonZeroU64>()
                .map_err(|_| "--place expects a positive Place number")?;
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec!["restore-source".to_owned(), format.to_owned(), place],
            )
        }
        "fleet revoke" => {
            let node = invocation
                .positional
                .ok_or("fleet revoke requires a node number or invitation ID")?;
            if let Some(key) = node.strip_prefix("hi1_") {
                if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("invalid invitation ID".into());
                }
            } else {
                node.parse::<u64>()
                    .map_err(|_| "expected a node number or invitation ID")?;
            }
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec!["revoke".to_owned(), format.to_owned(), node],
            )
        }
        "fleet invite" => {
            let format = if json { "json" } else { "text" };
            let mut args = vec!["invite".to_owned(), format.to_owned()];
            if let Some(ms) = expiry {
                ms.parse::<u64>()
                    .map_err(|_| "--expires-at expects Unix milliseconds")?;
                args.push(ms);
            } else if failure_domain.is_some() {
                args.push(String::new());
            }
            args.extend(failure_domain);
            ("fleet_ask", "fleet operator client", args)
        }
        _ => {
            let (verb, target) = if name == "fleet remove" {
                let place = place.ok_or("fleet remove requires --place P")?;
                place
                    .parse::<std::num::NonZeroU64>()
                    .map_err(|_| "--place expects a positive Place number")?;
                ("remove", place)
            } else {
                let node = invocation.positional.ok_or("fleet drain requires NODE")?;
                node.parse::<u64>()
                    .map_err(|_| "NODE expects an unsigned integer")?;
                ("drain", node)
            };
            // Zero waits without limit; a drain without --wait returns its acceptance.
            // `--wait=erased` waits without limit past the retention window to `Removed`.
            let (mode, limit) = match wait {
                None => ("once", 0u128),
                Some(None) => ("erased", 0u128),
                Some(Some(None)) => ("wait", 0u128),
                Some(Some(Some(limit))) => ("wait", limit.as_millis().max(1)),
            };
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec![
                    verb.to_owned(),
                    format.to_owned(),
                    target,
                    mode.to_owned(),
                    limit.to_string(),
                ],
            )
        }
    };
    let installed = toolchain::require_installation(&compiler_executable()?, name, "")?;
    let helper = toolchain::installed_input(installed.libexec(helper), input)?;
    std::env::set_current_dir(&state).map_err(|e| format!("--state {state}: {e}"))?;
    crate::operator::check_state(std::path::Path::new("."))?;
    if name == "fleet control" {
        let state = std::path::Path::new(".");
        let code = if founder {
            crate::launcher::found::serve_founder(state, &arguments[0])?
        } else {
            if !state.join("identity/key.der").is_file() {
                return Err("fleet control needs the controller identity".into());
            }
            crate::launcher::found::serve(state, &arguments[0])?
        };
        return Ok(Outcome::Exit(code));
    }
    Ok(Outcome::Launch(Launch {
        image: helper.clone(),
        argv: std::iter::once(helper.into_os_string())
            .chain(arguments.into_iter().map(Into::into))
            .collect(),
        env: Vec::new(),
        mode: crate::tape_cli::outputs::Mode::Run,
        keep: None,
        json_helper: json.then_some((
            name,
            if wait.is_some() {
                hirsel_envelope::ContractMode::Wait
            } else {
                hirsel_cli_args::default_contract(name)
            },
        )),
    }))
}
