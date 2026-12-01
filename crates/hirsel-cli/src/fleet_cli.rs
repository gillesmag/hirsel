//! Run the installed controller, its operator client or the simulator, or build an
//! explicitly selected Fleet package.
use crate::request::Launch;
use crate::toolchain;
use hirsel_cli_args::{CompilerOption as Opt, FleetOption, Request};
use hirsel_host_tools::compiler_executable;

pub(crate) fn prepare(
    invocation: &mut Request<Opt>,
) -> Result<Option<Launch>, Box<dyn std::error::Error>> {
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
            Opt::SimSeed(v) => {
                v.parse::<u64>().map_err(|_| "--seed expects a u64")?;
                forwarded.push("--seed".to_owned());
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
        }));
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

/// `fleet control`, `status`, `drain`, `invite`, `deploy` and `join`: enter the state
/// directory, which the installed helpers' grants name as their working directory, and
/// run the helper.
pub(crate) fn controller(
    invocation: Request<FleetOption>,
) -> Result<Launch, Box<dyn std::error::Error>> {
    if hirsel_core_driver::working_sets::serving() {
        return Err("a resident compiler serves build and run requests only".into());
    }
    let name = invocation.command.name;
    let (mut state, mut node, mut listen, mut wait, mut json) = (None, None, None, None, false);
    let (mut place, mut host, mut pin, mut seed) = (None, None, None, None);
    for option in invocation.options {
        match option {
            FleetOption::FleetState(dir) => state = Some(dir),
            FleetOption::FleetNode(n) => node = Some(n),
            FleetOption::FleetListen(addr) => listen = Some(addr),
            FleetOption::FleetPlace(p) => place = Some(p),
            FleetOption::FleetHost(n) => host = Some(n),
            FleetOption::FleetPin(hex) => pin = Some(hex),
            FleetOption::FleetController(text) => seed = Some(text),
            FleetOption::Wait(limit) => wait = Some(limit),
            FleetOption::Json => json = true,
        }
    }
    let state = state.ok_or_else(|| format!("{name} requires --state DIR"))?;
    let (helper, input, arguments) = match name {
        "fleet control" => {
            let node = node.ok_or("fleet control requires --node N")?;
            node.parse::<u64>()
                .map_err(|_| "--node expects an unsigned integer")?;
            let listen = listen.ok_or("fleet control requires --listen IP:PORT")?;
            listen
                .parse::<std::net::SocketAddr>()
                .map_err(|_| "--listen expects IP:PORT")?;
            ("fleet_control", "fleet controller", vec![node, listen])
        }
        "fleet status" => {
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec!["status".to_owned(), format.to_owned()],
            )
        }
        "fleet invite" => {
            let target = invocation.positional.ok_or("fleet invite requires NODE")?;
            target
                .parse::<u64>()
                .map_err(|_| "NODE expects an unsigned integer")?;
            let pin = pin.ok_or("fleet invite requires --pin HEX")?;
            if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("--pin is 64 hex digits".into());
            }
            let listen = listen.ok_or("fleet invite requires --listen IP:PORT")?;
            listen
                .parse::<std::net::SocketAddr>()
                .map_err(|_| "--listen expects IP:PORT")?;
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec!["invite".to_owned(), format.to_owned(), target, pin, listen],
            )
        }
        "fleet join" => {
            let listen = listen.ok_or("fleet join requires --listen IP:PORT")?;
            listen
                .parse::<std::net::SocketAddr>()
                .map_err(|_| "--listen expects IP:PORT")?;
            let seed = seed.ok_or("fleet join requires --controller SEED")?;
            ("fleet_join", "fleet link endpoint", vec![listen, seed])
        }
        "fleet deploy" => {
            let group = invocation.positional.ok_or("fleet deploy requires GROUP")?;
            let place = place.ok_or("fleet deploy requires --place P")?;
            place
                .parse::<u64>()
                .map_err(|_| "--place expects an unsigned integer")?;
            let host = match host {
                Some(n) => {
                    n.parse::<u64>()
                        .map_err(|_| "--host expects an unsigned integer")?;
                    n
                }
                None => "-".to_owned(),
            };
            let (mode, limit) = match wait {
                None => ("once", 0u128),
                Some(None) => ("wait", 0u128),
                Some(Some(limit)) => ("wait", limit.as_millis().max(1)),
            };
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec![
                    "deploy".to_owned(),
                    format.to_owned(),
                    place,
                    host,
                    group,
                    mode.to_owned(),
                    limit.to_string(),
                ],
            )
        }
        _ => {
            let target = invocation.positional.ok_or("fleet drain requires NODE")?;
            target
                .parse::<u64>()
                .map_err(|_| "NODE expects an unsigned integer")?;
            // Zero waits without limit; a drain without --wait returns its acceptance.
            let (mode, limit) = match wait {
                None => ("once", 0u128),
                Some(None) => ("wait", 0u128),
                Some(Some(limit)) => ("wait", limit.as_millis().max(1)),
            };
            let format = if json { "json" } else { "text" };
            (
                "fleet_ask",
                "fleet operator client",
                vec![
                    "drain".to_owned(),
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
    if name == "fleet control" {
        for dir in ["store", "identity"] {
            match std::fs::create_dir(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(format!("--state {state}/{dir}: {e}").into());
                }
                _ => {}
            }
        }
        // A listener binds an empty slot. A socket no process accepts on is a stopped
        // controller's; one that accepts is a running controller, which keeps the slot.
        match std::os::unix::net::UnixStream::connect("fleet.sock") {
            Ok(_) => {
                return Err(
                    format!("a Fleet controller already runs on {state}/fleet.sock").into(),
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file("fleet.sock")
                    .map_err(|e| format!("--state {state}/fleet.sock: {e}"))?;
            }
            Err(_) => {}
        }
    }
    Ok(Launch {
        image: helper.clone(),
        argv: std::iter::once(helper.into_os_string())
            .chain(arguments.into_iter().map(Into::into))
            .collect(),
        env: Vec::new(),
        mode: crate::tape_cli::outputs::Mode::Run,
        keep: None,
    })
}
