//! Run the installed controller, its operator client or the simulator, or build an
//! explicitly selected Fleet package.
use crate::request::{Launch, Outcome};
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

/// `fleet control`, `status`, `drain` and `invite`: enter the state
/// directory, which the installed helpers' grants name as their working directory, and
/// run the helper.
pub(crate) fn controller(
    invocation: Request<FleetOption>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if hirsel_core_driver::working_sets::serving() {
        return Err("a resident compiler serves build and run requests only".into());
    }
    let name = invocation.command.name;
    let (mut state, mut listen, mut wait, mut json) = (None, None, None, false);
    let mut expiry = None;
    for option in invocation.options {
        match option {
            FleetOption::FleetState(dir) => state = Some(dir),
            FleetOption::FleetListen(addr) => listen = Some(addr),
            FleetOption::FleetExpiry(ms) => expiry = Some(ms),
            FleetOption::Wait(limit) => wait = Some(limit),
            FleetOption::Json => json = true,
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
        "fleet invite" => {
            let format = if json { "json" } else { "text" };
            let mut args = vec!["invite".to_owned(), format.to_owned()];
            if let Some(ms) = expiry {
                ms.parse::<u64>()
                    .map_err(|_| "--expires-at expects Unix milliseconds")?;
                args.push(ms);
            }
            ("fleet_ask", "fleet operator client", args)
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
    crate::operator::check_state(std::path::Path::new("."))?;
    if name == "fleet control" {
        for dir in ["store", "identity"] {
            match std::fs::create_dir(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(format!("--state {state}/{dir}: {e}").into());
                }
                _ => {}
            }
        }
        crate::launcher::found::prepare_sockets(std::path::Path::new("."))?;
    }
    if name == "fleet control" {
        let mut command = std::process::Command::new(&helper);
        command.args(arguments);
        let right = crate::launch_settings::fleet_dns(std::path::Path::new("."), &mut command)?;
        let status = match right {
            None => hirsel_launch::execute(&mut command, &helper)?,
            Some(right) => run_with_dns_right(command, &helper, right)?,
        };
        if !status.success() {
            eprintln!("hirsel: main {}", hirsel_launch::outcome_text(status));
        }
        return Ok(Outcome::Exit(hirsel_launch::guest_exit(status)));
    }
    Ok(Outcome::Launch(Launch {
        image: helper.clone(),
        argv: std::iter::once(helper.into_os_string())
            .chain(arguments.into_iter().map(Into::into))
            .collect(),
        env: Vec::new(),
        mode: crate::tape_cli::outputs::Mode::Run,
        keep: None,
    }))
}

fn run_with_dns_right(
    mut command: std::process::Command,
    helper: &std::path::Path,
    right: hirsel_core_net::secret_rights::SecretRight,
) -> std::io::Result<std::process::ExitStatus> {
    use hirsel_core_ids::launch::FIRST_INHERITED_FD;
    use hirsel_core_net::secret_rights;
    use std::{fs::File, io, io::Write, os::fd::AsRawFd, os::unix::process::CommandExt};

    let bytes = secret_rights::encode(&[right])?;
    let (reader, writer) = secret_rights::pipe()?;
    // SAFETY: this changes the mode of the freshly owned write descriptor.
    if unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let slot = FIRST_INHERITED_FD;
    command.env(
        secret_rights::SECRET_RIGHTS_ENV,
        secret_rights::designation(std::process::id() as i32, slot),
    );
    // SAFETY: this closure holds the read descriptor and uses only descriptor
    // operations before exec.
    unsafe {
        command.pre_exec(move || {
            let fd = reader.as_raw_fd();
            let moved = if fd == slot {
                libc::fcntl(fd, libc::F_SETFD, 0)
            } else {
                libc::dup2(fd, slot)
            };
            if moved < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    std::thread::scope(|scope| {
        let deliver = std::thread::Builder::new()
            .spawn_scoped(scope, move || File::from(writer).write_all(&bytes))?;
        let status = hirsel_launch::execute(&mut command, helper);
        drop(command);
        let sent = deliver
            .join()
            .map_err(|_| io::Error::other("Fleet DNS delivery panicked"))?;
        let status = status?;
        if status.success() {
            sent?;
        }
        Ok(status)
    })
}
