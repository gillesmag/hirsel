//! CLI entry point for `hirsel launcher` (docs/spec/launch.md "Starting the host",
//! "The launcher").
use std::ffi::OsString;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use super::admit::{Admission, launcher_envelope, write_envelope};
use super::bootstrap;
use super::cgroup::Lifecycle;
use super::stores::Stores;
use super::{Launcher, STAGING_BYTES, private_dir};

use crate::launch_settings as settings;

fn resolve_lifecycle(value: Option<String>) -> Result<Lifecycle, Box<dyn std::error::Error>> {
    match value.as_deref() {
        Some("managed") if hirsel_host_tools::CGROUPS => Ok(Lifecycle::Managed),
        Some("managed") => Err("host.lifecycle=managed requires Linux cgroups".into()),
        Some("leader") => Ok(Lifecycle::Leader),
        Some(_) => Err("host.lifecycle requires managed or leader".into()),
        None => Err("host.lifecycle is required".into()),
    }
}

/// Lock `state`, recover any child cgroups in managed mode, then serve the control
/// session on `SOCKET`.
pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: hirsel_cli_args::Request<hirsel_cli_args::LauncherOption>,
) -> Result<std::convert::Infallible, Box<dyn std::error::Error>> {
    use hirsel_cli_args::LauncherOption as Opt;
    let (mut control, mut state, mut admission_file) = (None, None, None);
    let (mut operator, mut platform_host) = (None, None);
    let (mut edge_https, mut edge_http) = (None, None);
    let mut settings = settings::Assignments::default();
    for option in invocation.options {
        match option {
            Opt::Control(value) => control = Some(PathBuf::from(value)),
            Opt::Admission(value) => admission_file = Some(PathBuf::from(value)),
            Opt::HostState(value) => state = Some(PathBuf::from(value)),
            Opt::OperatorListen(value) => operator = Some(PathBuf::from(value)),
            Opt::PlatformHost(value) => platform_host = Some(PathBuf::from(value)),
            Opt::EdgeHttps(value) => edge_https = Some(value),
            Opt::EdgeHttp(value) => edge_http = Some(value),
            Opt::Setting(value) => settings.insert(&value)?,
        }
    }
    let state_arg = state.ok_or("--state DIR is required")?;
    let control = control.ok_or("--control SOCKET is required")?;
    let production = operator.is_some();
    let (envelope, mut file) = launcher_envelope(production, admission_file)?;
    let lifecycle = resolve_lifecycle(settings::merge(
        settings::LIFECYCLE,
        settings.take(settings::LIFECYCLE),
        file.as_mut().and_then(|host| host.lifecycle.take()),
    )?)?;
    let policy = if production {
        settings::HostPolicy::resolve(&mut settings, file.as_ref())?
    } else {
        settings::HostPolicy::resolve(&mut Default::default(), None)?
    };
    let bootstrap_spec = match (operator, platform_host) {
        (None, None) => None,
        (Some(operator), program) => {
            let max_places = settings::merge(
                settings::MAX_PLACES.key,
                settings.number(settings::MAX_PLACES)?,
                file.as_ref().and_then(|s| s.max_places),
            )?
            .ok_or("host.max_places is required")?;
            settings::MAX_PLACES.check(max_places)?;
            let idle_ms = settings::merge(
                settings::IDLE.key,
                settings.number(settings::IDLE)?,
                file.as_ref().and_then(|s| s.idle_ms),
            )?
            .unwrap_or(hirsel_config_schema::host_v1::DEFAULT_IDLE_MS);
            settings::duration(settings::IDLE, idle_ms)?;
            Some((operator, program, max_places, idle_ms))
        }
        _ => return Err("--platform-host requires --operator-listen".into()),
    };
    // Bound once per host, before any child exists; the ingress gets a duplicate of each.
    // `--edge-http` alone serves the routes in plain HTTP behind a TLS-terminating upstream;
    // with `--edge-https` it answers HTTP-01 and redirects, so 443 never runs without it.
    let edge = match (edge_https, edge_http) {
        (None, None) => None,
        (Some(_), None) => {
            return Err("--edge-https requires --edge-http, which answers HTTP-01".into());
        }
        (Some(_), Some(_)) if bootstrap_spec.is_none() => {
            return Err("--edge-https requires --operator-listen".into());
        }
        (https, Some(http)) => {
            let (https, quic) = match https {
                Some(https_addr) => {
                    let https = std::net::TcpListener::bind(&https_addr)
                        .map_err(|e| format!("--edge-https {https_addr}: {e}"))?;
                    let quic_addr = https
                        .local_addr()
                        .map_err(|e| format!("--edge-https {https_addr}: {e}"))?;
                    let quic = std::net::UdpSocket::bind(quic_addr)
                        .map_err(|e| format!("--edge-https UDP {quic_addr}: {e}"))?;
                    (Some(https), Some(quic))
                }
                None => (None, None),
            };
            let http = std::net::TcpListener::bind(&http)
                .map_err(|e| format!("--edge-http {http}: {e}"))?;
            Some(super::ingress::Edge { https, http, quic })
        }
    };
    // The Fleet link helper's UDP address (fleet.md FLT-10); the host runs the helper.
    let fleet_listen = settings::merge(
        settings::FLEET_LISTEN,
        settings.take(settings::FLEET_LISTEN),
        file.as_mut()
            .and_then(|host| host.fleet.as_mut())
            .and_then(|fleet| fleet.listen.take()),
    )?;
    if let Some(listen) = &fleet_listen {
        if bootstrap_spec.is_none() {
            return Err(format!("{} requires --operator-listen", settings::FLEET_LISTEN).into());
        }
        listen
            .parse::<std::net::SocketAddr>()
            .map_err(|_| format!("{}: expects IP:PORT", settings::FLEET_LISTEN))?;
    }
    let mut certs_arguments = Vec::new();
    if production {
        if let Some(contact) = settings.take("place.certs.contact") {
            if contact.is_empty() {
                return Err("place.certs.contact requires a contact URI".into());
            }
            certs_arguments.push(format!("--certs-contact={contact}"));
        }
        if let Some(terms) = settings.take("place.certs.terms_agreed") {
            if terms
                .parse::<bool>()
                .map_err(|_| "place.certs.terms_agreed requires true or false")?
            {
                certs_arguments.push("--certs-terms-agreed".into());
            }
        }
    }
    let bucket = super::seat::Credentials::resolve(
        &mut settings,
        file.as_mut().and_then(|host| host.bucket.take()),
    )?;
    if bucket.is_some() && bootstrap_spec.is_none() {
        return Err("host.bucket requires --operator-listen".into());
    }
    settings.finish()?;
    let state = private_dir(state_arg)?;
    // A host with an edge KEK runs `certs@1` from this installation's helper, on a Store
    // in STATE/certs (certs.md CERT-9).
    let edge_settings = file.as_mut().and_then(|host| host.edge.take());
    let keks = edge_settings
        .as_ref()
        .map_or_else(Vec::new, |edge| edge.kek.clone());
    let mut certs = match edge_settings {
        Some(settings) if policy.edge_keks != 0 && bootstrap_spec.is_some() => {
            let program = crate::operator_cli::installed("certs_host")?;
            if !program.is_file() {
                return Err(format!(
                    "host.edge.kek: the installation has no certs_host at {}",
                    program.display()
                )
                .into());
            }
            std::fs::create_dir_all(state.join("certs"))?;
            Some(super::EdgeHost {
                program,
                state: state.clone(),
                settings,
                arguments: certs_arguments,
            })
        }
        _ => None,
    };
    let mut admission = None;
    let mut launcher = Launcher::new(&state, lifecycle, || {
        let mut stores = Stores::open(
            compiler,
            &state,
            std::time::Duration::from_secs(policy.publication_grace),
        )?;
        if let Some(edge) = certs.take() {
            stores.host_edge(edge);
        }
        if production {
            write_envelope(&state, &envelope, policy)?;
        }
        let mut opened = Admission::open(
            compiler,
            &state,
            stores.records(),
            envelope,
            STAGING_BYTES,
            policy,
        )?;
        if production {
            opened.tree_limits = super::admit::TreeLimits::admitted();
        }
        admission = Some(opened);
        Ok(stores)
    })?;
    launcher.supervisor.bucket = bucket;
    launcher.admit_with(admission.expect("opened with the stores"))?;
    launcher.listen(bind_control(&control)?)?;
    let mut embedded = None;
    if let Some((operator, program, max_places, idle_ms)) = bootstrap_spec {
        // The host's argv names both sockets relative to its working directory, STATE.
        let name = control
            .file_name()
            .filter(|_| control.parent().and_then(|p| p.canonicalize().ok()) == Some(state.clone()))
            .ok_or("--control must name a socket directly in --state")?;
        let program = match program {
            Some(program) => std::path::absolute(program)?,
            None => match super::embedded_host::stage()? {
                Some((directory, program)) => {
                    embedded = Some(directory);
                    program
                }
                None => {
                    eprintln!("hirsel launcher: the executable has no embedded platform host");
                    std::process::exit(74);
                }
            },
        };
        if !program.is_file() {
            eprintln!(
                "hirsel launcher: the installation has no platform host at {}",
                program.display()
            );
            std::process::exit(74);
        }
        launcher.supervise_telemetry(
            compiler,
            file.as_ref().and_then(|host| host.telemetry.as_ref()),
            hirsel_host_tools::compiler_executable()?,
            state.clone(),
        )?;
        launcher.supervise_ingress(program.clone(), state.clone(), edge, keks);
        launcher.supervise_pack_host(crate::operator_cli::installed("pack_host")?, state.clone());
        let operator = std::path::absolute(operator)?;
        let operator_name = operator
            .file_name()
            .ok_or("--operator-listen must name a socket")?;
        let mut args = vec![
            OsString::from("ctl"),
            name.to_owned(),
            OsString::from(max_places.to_string()),
            OsString::from(idle_ms.to_string()),
            operator_name.to_owned(),
        ];
        args.extend(
            policy
                .bootstrap_arguments()
                .map(|n| OsString::from(n.to_string())),
        );
        // The host asks for the link helper only when it has an address to run it on.
        args.push(OsString::from(fleet_listen.as_deref().unwrap_or("-")));
        args.extend([
            OsString::from(policy.place_publish_slots.to_string()),
            OsString::from(policy.place_image_bytes.to_string()),
            OsString::from(compiler.0.to_string()),
        ]);
        args.push(OsString::from(
            launcher
                .supervisor
                .bucket
                .as_ref()
                .map_or_else(|| "-".into(), |bucket| bucket.preview()),
        ));
        if fleet_listen.is_some() {
            let link = crate::operator_cli::installed("fleet_link")?;
            if !link.is_file() {
                return Err(format!(
                    "{}: the installation has no fleet_link at {}",
                    settings::FLEET_LISTEN,
                    link.display()
                )
                .into());
            }
            launcher.supervise_link(link, state.clone());
        }
        // The host's one Dir is STATE/catalog; it creates the catalog store inside it.
        std::fs::create_dir_all(state.join("catalog"))?;
        launcher.bootstrap = Some(bootstrap::Bootstrap::new(
            program,
            args,
            state.clone(),
            bind_control(&operator)?,
            policy,
            launcher.sinks(),
        ));
    }
    loop {
        launcher.wait_turn(None)?;
        if let Some(code) = launcher.bootstrap.as_ref().and_then(|b| b.stopped()) {
            eprintln!("hirsel launcher: the platform host ended with status {code}");
            drop(launcher);
            drop(embedded);
            std::process::exit(code);
        }
    }
}

/// Bind a control socket at `path` that only its owner can connect to. A stale socket
/// nobody answers on is replaced; a live one is in use.
pub(crate) fn bind_control(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() || UnixStream::connect(path).is_ok() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}
