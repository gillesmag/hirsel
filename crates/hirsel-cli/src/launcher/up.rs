//! Install the service and its public sockets in the system manager.
use std::fs;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Error = Box<dyn std::error::Error>;
pub(crate) const STATE: &str = "/var/lib/hirsel";
pub(crate) const KEY_CONFIG: &str = "/var/lib/hirsel-credentials";
pub(crate) const DEFAULT_UNITS: &str = "/etc/systemd/system";
pub(crate) const FLEET_CONTROL_UNIT: &str = "hirsel-fleet-control.service";
const MANAGED_HEADER: &str = "# Managed by hirsel up\n";
const OPTIONAL_MANAGED_UNITS: &[&str] = &[
    "hirsel-https.socket",
    "hirsel-quic.socket",
    FLEET_CONTROL_UNIT,
];
const PIN_WAIT: Duration = Duration::from_secs(5);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Public edge ports installed for socket activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ports {
    pub(crate) http: u16,
    pub(crate) https: Option<u16>,
    pub(crate) quic: Option<u16>,
}

impl Ports {
    pub(crate) const DEFAULT: Self = Self {
        http: 80,
        https: Some(443),
        quic: Some(443),
    };

    pub(crate) fn parse(spec: &str) -> Result<Self, Error> {
        let mut parsed = Vec::new();
        for part in spec.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return Err("--ports expects HTTP[,HTTPS[,QUIC]]".into());
            }
            let port: u16 = trimmed
                .parse()
                .map_err(|_| format!("invalid port {trimmed:?} in --ports"))?;
            if port == 0 {
                return Err("--ports values must be in 1..=65535".into());
            }
            parsed.push(port);
        }
        match parsed.as_slice() {
            [http] => Ok(Self {
                http: *http,
                https: None,
                quic: None,
            }),
            [http, https] => {
                if http == https {
                    return Err("--ports http and https ports must differ".into());
                }
                Ok(Self {
                    http: *http,
                    https: Some(*https),
                    quic: Some(*https),
                })
            }
            [http, https, quic] => {
                if http == https {
                    return Err("--ports http and https ports must differ".into());
                }
                Ok(Self {
                    http: *http,
                    https: Some(*https),
                    quic: Some(*quic),
                })
            }
            _ => Err("--ports expects HTTP[,HTTPS[,QUIC]]".into()),
        }
    }

    pub(crate) fn is_default(self) -> bool {
        self == Self::DEFAULT
    }

    pub(crate) fn format_cli(self) -> String {
        match (self.https, self.quic) {
            (None, None) => self.http.to_string(),
            (Some(https), Some(quic)) if https == quic => format!("{},{https}", self.http),
            (Some(https), Some(quic)) => format!("{},{https},{quic}", self.http),
            (Some(https), None) => format!("{},{https}", self.http),
            (None, Some(quic)) => format!("{},{quic}", self.http),
        }
    }

    pub(crate) fn sockets(self) -> Vec<(&'static str, &'static str, u16)> {
        let mut result = vec![("http", "Stream", self.http)];
        if let Some(https) = self.https {
            result.push(("https", "Stream", https));
        }
        if let Some(quic) = self.quic {
            result.push(("quic", "Datagram", quic));
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UpConfig {
    state: PathBuf,
    units: PathBuf,
    ports: Ports,
    fleet_listen: Option<SocketAddr>,
    print_pin: bool,
    join: Option<String>,
    runner: bool,
}

impl UpConfig {
    fn parse(options: &[hirsel_cli_args::UpOption]) -> Result<Self, Error> {
        use hirsel_cli_args::UpOption;
        let mut state: Option<PathBuf> = None;
        let mut units: Option<PathBuf> = None;
        let mut ports: Option<Ports> = None;
        let mut fleet_listen: Option<SocketAddr> = None;
        let mut print_pin = false;
        let mut join: Option<String> = None;
        let mut runner = false;

        for option in options {
            match option {
                UpOption::HostState(dir) => {
                    state = Some(validate_abs_dir(dir, "--state", true)?);
                }
                UpOption::UpUnits(dir) => {
                    units = Some(validate_abs_dir(dir, "--units", false)?);
                }
                UpOption::UpPorts(spec) => {
                    ports = Some(Ports::parse(spec)?);
                }
                UpOption::UpFleetListen(addr) => {
                    let parsed: SocketAddr =
                        addr.parse().map_err(|_| "--fleet-listen expects IP:PORT")?;
                    fleet_listen = Some(parsed);
                }
                UpOption::PrintPin => print_pin = true,
                UpOption::Join(token) => join = Some(token.clone()),
                UpOption::HostRole(role) if role == "runner" => runner = true,
                UpOption::HostRole(_) => return Err("unknown host role (expected runner)".into()),
            }
        }

        if runner {
            if join.is_some() {
                return Err("--role runner and --join cannot be combined".into());
            }
            if state.is_some() || ports.is_some() || fleet_listen.is_some() || print_pin {
                return Err(
                    "--role runner cannot be combined with --state, --ports, --fleet-listen or --print-pin"
                        .into(),
                );
            }
        }
        if join.is_some() && fleet_listen.is_some() {
            return Err("--join and --fleet-listen cannot be combined".into());
        }

        Ok(Self {
            state: state.unwrap_or_else(|| PathBuf::from(STATE)),
            units: units.unwrap_or_else(|| PathBuf::from(DEFAULT_UNITS)),
            ports: ports.unwrap_or(Ports::DEFAULT),
            fleet_listen,
            print_pin,
            join,
            runner,
        })
    }
}

fn validate_abs_dir(raw: &str, flag: &str, reject_root: bool) -> Result<PathBuf, Error> {
    if !raw.starts_with('/') || raw.chars().any(|c| c.is_control()) {
        return Err(format!("{flag} requires an absolute path without control characters").into());
    }
    let path = PathBuf::from(raw);
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(format!("{flag} must not contain '..'").into());
    }
    if reject_root && path == Path::new("/") {
        return Err(format!("{flag} cannot be /").into());
    }
    Ok(path)
}

fn run(program: &str, args: &[&str]) -> Result<(), Error> {
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        return Err(format!("{program} {} exited {status}", args.join(" ")).into());
    }
    Ok(())
}

fn is_active(unit: &str) -> Result<bool, Error> {
    Ok(Command::new("/usr/bin/systemctl")
        .args(["is-active", "--quiet", unit])
        .status()?
        .success())
}

fn is_hirsel_managed_unit(name: &str, existing: &[u8]) -> bool {
    if existing.starts_with(MANAGED_HEADER.as_bytes()) {
        return true;
    }
    let Ok(text) = std::str::from_utf8(existing) else {
        return false;
    };
    match name {
        "hirsel.service" => {
            text.starts_with("[Unit]\nDescription=Hirsel host\n")
                && text.contains("\nUser=hirsel\n")
                && text.contains(" host run")
        }
        "hirsel-http.socket" | "hirsel-https.socket" | "hirsel-quic.socket" => {
            text.starts_with("[Unit]\nDescription=Hirsel ")
                && text.contains("\nService=hirsel.service\n")
        }
        FLEET_CONTROL_UNIT => {
            text.starts_with("[Unit]\nDescription=Hirsel Fleet controller\n")
                && text.contains("\nUser=hirsel\n")
                && text.contains(" fleet control ")
        }
        "hirsel-runner.service" | "hirsel-test-attempt.service" | "run-hirselwork.mount" => {
            text.starts_with("[Unit]\nDescription=Hirsel ")
        }
        _ => false,
    }
}

fn install_file(dir: &Path, name: &str, contents: &str) -> io::Result<bool> {
    let path = dir.join(name);
    let replace = match fs::read(&path) {
        Ok(existing) if existing == contents.as_bytes() => return Ok(false),
        Ok(existing) if is_hirsel_managed_unit(name, &existing) => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} contains a different unit; inspect it before installing",
                    path.display()
                ),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(contents.as_bytes())?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(&path).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(&path).map_err(|e| e.error)?;
    }
    fs::File::open(dir)?.sync_all()?;
    Ok(true)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct UnitChanges {
    changed: Vec<String>,
    removed: Vec<String>,
}

fn verify_units_installable(dir: &Path, desired: &[(String, String)]) -> Result<(), Error> {
    for (name, body) in desired {
        match fs::read(dir.join(name)) {
            Ok(existing)
                if existing != body.as_bytes() && !is_hirsel_managed_unit(name, &existing) =>
            {
                return Err(format!(
                    "{name} contains a different unit; inspect it before installing"
                )
                .into());
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn apply_units(
    dir: &Path,
    desired: &[(String, String)],
    optional_managed: &[&str],
) -> Result<UnitChanges, Error> {
    verify_units_installable(dir, desired)?;
    let mut changes = UnitChanges::default();
    for (name, body) in desired {
        if install_file(dir, name, body)? {
            changes.changed.push(name.clone());
        }
    }
    for &name in optional_managed {
        if desired.iter().any(|(unit, _)| unit == name) {
            continue;
        }
        let path = dir.join(name);
        match fs::read(&path) {
            Ok(existing) if is_hirsel_managed_unit(name, &existing) => {
                fs::remove_file(&path)?;
                changes.removed.push(name.to_owned());
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    if !changes.removed.is_empty() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(changes)
}

fn unit_exe(exe: &Path) -> Result<String, Error> {
    let exe = exe.to_str().ok_or("installation path must be UTF-8")?;
    if !exe.starts_with('/') || exe.chars().any(|c| c.is_control()) {
        return Err(
            "systemd needs an absolute installation path without control characters".into(),
        );
    }
    Ok(escape_systemd_quoted(exe))
}

fn escape_systemd_quoted(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$")
}

fn state_directory_rel(state: &Path) -> Option<String> {
    let rel = state.strip_prefix("/var/lib").ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.is_empty()
                    || s.chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == '%' || c == '$')
                {
                    return None;
                }
                parts.push(s);
            }
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn unit_working_dir(state: &Path) -> Result<String, Error> {
    let text = state.to_str().ok_or("state path must be UTF-8")?;
    if !text.starts_with('/') || text.chars().any(|c| c.is_control()) {
        return Err("systemd needs an absolute state path without control characters".into());
    }
    if text
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '\\' || c == '%' || c == '$')
    {
        Ok(format!("\"{}\"", escape_systemd_quoted(text)))
    } else {
        Ok(text.to_owned())
    }
}

fn state_dir_lines(state: &Path) -> Result<String, Error> {
    if let Some(rel) = state_directory_rel(state) {
        Ok(format!("StateDirectory={rel} hirsel-credentials\n"))
    } else {
        let escaped = unit_exe(state)?;
        Ok(format!(
            "StateDirectory=hirsel-credentials\nReadWritePaths=\"{escaped}\"\n"
        ))
    }
}

fn units(
    exe: &Path,
    state: &Path,
    ports: Ports,
    joined: bool,
    fleet_listen: Option<SocketAddr>,
) -> Result<Vec<(String, String)>, Error> {
    let exe_escaped = unit_exe(exe)?;
    let state_escaped = unit_exe(state)?;
    let working_dir = unit_working_dir(state)?;
    let state_dirs = state_dir_lines(state)?;
    let mut result = Vec::new();
    let mut required_sockets = Vec::new();
    for (name, kind, port) in ports.sockets() {
        let unit = format!("hirsel-{name}.socket");
        let body = format!(
            "{MANAGED_HEADER}[Unit]\nDescription=Hirsel {name} socket\n\n[Socket]\nListen{kind}=[::]:{port}\nBindIPv6Only=both\nFileDescriptorName={name}\nService=hirsel.service\n"
        );
        required_sockets.push(unit.clone());
        result.push((unit, body));
    }
    let sockets = required_sockets.join(" ");
    let mut requires = required_sockets;
    if let Some(listen) = fleet_listen {
        let fleet_body = format!(
            r#"{MANAGED_HEADER}[Unit]
Description=Hirsel Fleet controller
After=network-online.target
Wants=network-online.target

[Service]
Type=exec
User=hirsel
Group=hirsel
{state_dirs}Environment=XDG_CONFIG_HOME={KEY_CONFIG}
StateDirectoryMode=0700
WorkingDirectory={working_dir}
UMask=0077
Restart=always
RestartSec=2
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=read-only
PrivateTmp=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectClock=yes
ExecStart="{exe_escaped}" fleet control --state "{state_escaped}" --listen {listen} --founder

[Install]
WantedBy=multi-user.target
"#
        );
        result.push((FLEET_CONTROL_UNIT.into(), fleet_body));
        requires.push(FLEET_CONTROL_UNIT.into());
    }
    let deps = requires.join(" ");
    let default_state = state == Path::new(STATE);
    let state_flag = if default_state {
        String::new()
    } else {
        format!(" --state \"{state_escaped}\"")
    };
    let ports_flag = if ports.is_default() {
        String::new()
    } else {
        format!(" --ports {}", ports.format_cli())
    };
    let role_flag = if joined { " --joined" } else { "" };
    let external_flag = if fleet_listen.is_some() {
        " --external-controller"
    } else {
        ""
    };
    let body = format!(
        r#"{MANAGED_HEADER}[Unit]
Description=Hirsel host
Requires={deps}
After={deps}

[Service]
Type=exec
User=hirsel
Group=hirsel
{state_dirs}Environment=XDG_CONFIG_HOME={KEY_CONFIG}
StateDirectoryMode=0700
WorkingDirectory={working_dir}
UMask=0077
Delegate=yes
Restart=always
RestartSec=2
Sockets={sockets}
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=read-only
PrivateTmp=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectClock=yes
ExecStart="{exe_escaped}" host run{role_flag}{state_flag}{ports_flag}{external_flag}
ExecStartPost="{exe_escaped}" host ready{state_flag}

[Install]
WantedBy=multi-user.target
"#
    );
    result.push(("hirsel.service".into(), body));
    Ok(result)
}

fn check_ports(units_dir: &Path, ports: Ports, desired: &[(String, String)]) -> Result<(), Error> {
    for (name, kind, port) in ports.sockets() {
        let unit = format!("hirsel-{name}.socket");
        let unchanged = desired
            .iter()
            .find(|(candidate, _)| candidate == &unit)
            .is_some_and(|(_, body)| {
                fs::read(units_dir.join(&unit)).ok().as_deref() == Some(body.as_bytes())
            });
        if unchanged && is_active(&unit)? {
            continue;
        }
        let address = (std::net::Ipv6Addr::UNSPECIFIED, port);
        let probe = if kind == "Stream" {
            std::net::TcpListener::bind(address).map(drop)
        } else {
            std::net::UdpSocket::bind(address).map(drop)
        };
        probe.map_err(|e| {
            format!(
                "cannot reserve {name} port {port}: {e}; free this port before running hirsel up"
            )
        })?;
    }
    Ok(())
}

fn ensure_custom_state_dir(state: &Path) -> Result<(), Error> {
    if state_directory_rel(state).is_some() || state.try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(state)?;
    fs::set_permissions(state, fs::Permissions::from_mode(0o700))?;
    // SAFETY: getpwnam takes a NUL-terminated string and returns a static passwd pointer.
    let pw = unsafe { libc::getpwnam(c"hirsel".as_ptr()) };
    if pw.is_null() {
        return Err("system user hirsel was not created by systemd-sysusers".into());
    }
    // SAFETY: pw was checked non-null immediately above.
    let (uid, gid) = unsafe { ((*pw).pw_uid, (*pw).pw_gid) };
    std::os::unix::fs::chown(state, Some(uid), Some(gid))?;
    Ok(())
}

struct EffectiveUserGuard {
    restore: bool,
}

impl EffectiveUserGuard {
    fn enter(uid: u32, gid: u32) -> io::Result<Self> {
        let current = crate::operator::operator_uid();
        if current == uid {
            return Ok(Self { restore: false });
        }
        if current != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("pairing socket is owned by uid {uid}, not current uid {current}"),
            ));
        }
        // SAFETY: hirsel up is single-threaded and runs as root; switch egid before euid.
        if unsafe { libc::setegid(gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: switching euid to the service account for SO_PEERCRED on launcher-pair.sock.
        if unsafe { libc::seteuid(uid) } != 0 {
            let err = io::Error::last_os_error();
            // SAFETY: restoring root egid on failure.
            unsafe {
                let _ = libc::setegid(0);
            }
            return Err(err);
        }
        Ok(Self { restore: true })
    }
}

impl Drop for EffectiveUserGuard {
    fn drop(&mut self) {
        if self.restore {
            // SAFETY: restoring root euid and egid from saved set-user-ID 0.
            unsafe {
                let _ = libc::seteuid(0);
                let _ = libc::setegid(0);
            }
        }
    }
}

fn is_valid_pairing_code(code: &str) -> bool {
    if code.len() != 41 {
        return false;
    }
    let Some((slot, password)) = code.split_once('-') else {
        return false;
    };
    slot.len() == 32
        && slot.bytes().all(|b| b.is_ascii_hexdigit())
        && password.len() == 8
        && password.bytes().all(|b| b.is_ascii_digit())
}

fn read_pairing_code(state: &Path, timeout: Duration) -> Result<String, Error> {
    let sock_path = state.join(crate::operator_cli::pairing::LOCAL_SOCKET);
    let deadline = Instant::now() + timeout;
    let meta = loop {
        match fs::symlink_metadata(&sock_path) {
            Ok(meta) => break meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(format!(
                    "cannot print pairing code: {} not found; configure host.operator_listen before using --print-pin",
                    sock_path.display()
                )
                .into());
            }
            Err(e) => return Err(e.into()),
        }
    };
    if !meta.file_type().is_socket() || meta.mode() & 0o777 != 0o600 {
        return Err(format!("{} must be a private mode-0600 socket", sock_path.display()).into());
    }
    let state_meta = fs::symlink_metadata(state)?;
    if !state_meta.is_dir() || state_meta.uid() != meta.uid() || state_meta.mode() & 0o077 != 0 {
        return Err(format!(
            "{} must be a private directory owned by the service account",
            state.display()
        )
        .into());
    }
    let _guard = EffectiveUserGuard::enter(meta.uid(), meta.gid())?;
    loop {
        let socket = UnixStream::connect(&sock_path)?;
        if hirsel_host_tools::peer_uid(&socket)? != meta.uid() {
            return Err("pairing socket listener is owned by another user".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        socket.set_read_timeout(Some(remaining.max(Duration::from_millis(100))))?;
        let mut code = String::new();
        socket.take(64).read_to_string(&mut code)?;
        if is_valid_pairing_code(&code) {
            return Ok(code);
        }
        if code.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        return Err("host did not issue a valid pairing code".into());
    }
}

mod ready;
mod runner;

pub(crate) use ready::ready;

#[cfg(test)]
mod laws;

pub(crate) fn install(options: &[hirsel_cli_args::UpOption]) -> Result<(), Error> {
    let config = UpConfig::parse(options)?;
    if !Path::new("/run/systemd/system").is_dir() {
        return Err(
            "hirsel up requires a systemd system manager; boot Linux with systemd as PID 1".into(),
        );
    }
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").is_file() {
        return Err("hirsel up requires cgroup v2; boot with the unified cgroup hierarchy".into());
    }
    if crate::operator::operator_uid() != 0 {
        return Err("run sudo hirsel up to install the system service".into());
    }
    let exe = hirsel_host_tools::compiler_executable()?;
    let dir = config.units.as_path();
    let lock = fs::File::open(dir)?;
    lock.lock()?;
    runner::check_role(dir, config.runner)?;
    if config.runner {
        return runner::install(dir, &exe);
    }
    for name in ["fleet_control", "fleet_ask"] {
        if !crate::operator_cli::installed(name)?.is_file() {
            return Err(format!("install the complete Hirsel release (missing {name})").into());
        }
    }
    let joined = config.join.is_some() || config.state.join("fleet/enrollment").try_exists()?;
    if joined && config.fleet_listen.is_some() {
        return Err("--fleet-listen cannot be used with a joined host state".into());
    }
    let desired = units(
        &exe,
        &config.state,
        config.ports,
        joined,
        config.fleet_listen,
    )?;
    check_ports(dir, config.ports, &desired)?;
    verify_units_installable(dir, &desired)?;
    if let Some(token) = config.join.as_deref() {
        super::joining::install(&config.state, token)?;
    }
    let changes = apply_units(dir, &desired, OPTIONAL_MANAGED_UNITS)?;
    let mut add = Command::new("/usr/bin/systemd-sysusers")
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    let write = add
        .stdin
        .take()
        .unwrap()
        .write_all(b"u hirsel - \"Hirsel host\" /var/lib/hirsel\n");
    let status = add.wait()?;
    write?;
    if !status.success() {
        return Err(format!("systemd-sysusers exited {status}").into());
    }
    ensure_custom_state_dir(&config.state)?;
    run("/usr/bin/systemctl", &["daemon-reload"])?;
    for removed in &changes.removed {
        if is_active(removed).unwrap_or(false) {
            let _ = run("/usr/bin/systemctl", &["stop", removed]);
        }
        let _ = run("/usr/bin/systemctl", &["disable", removed]);
    }
    let service_active = is_active("hirsel.service")?;
    let any_unit_change = !changes.changed.is_empty() || !changes.removed.is_empty();
    let socket_changed = changes.changed.iter().any(|name| name.ends_with(".socket"));
    if service_active && any_unit_change {
        if socket_changed {
            let mut stop_args = vec!["stop", "hirsel.service"];
            for name in &changes.changed {
                if name.ends_with(".socket") {
                    stop_args.push(name);
                }
            }
            run("/usr/bin/systemctl", &stop_args)?;
            run("/usr/bin/systemctl", &["start", "hirsel.service"]).map_err(|error| {
                format!("{error}; inspect journalctl -u hirsel.service and the hirsel socket units")
            })?;
        } else {
            if changes
                .changed
                .iter()
                .any(|name| name == FLEET_CONTROL_UNIT)
                && is_active(FLEET_CONTROL_UNIT)?
            {
                run("/usr/bin/systemctl", &["restart", FLEET_CONTROL_UNIT])?;
            }
            run("/usr/bin/systemctl", &["restart", "hirsel.service"]).map_err(|error| {
                format!("{error}; inspect journalctl -u hirsel.service and the hirsel socket units")
            })?;
        }
    } else {
        // Socket activation itself reserves the ports. A conflict fails this start
        // and systemd retains the conflicting listener for its original owner.
        run("/usr/bin/systemctl", &["start", "hirsel.service"]).map_err(|error| {
            format!("{error}; inspect journalctl -u hirsel.service and the hirsel socket units")
        })?;
    }
    if config.fleet_listen.is_some() {
        run("/usr/bin/systemctl", &["enable", FLEET_CONTROL_UNIT])?;
    }
    run("/usr/bin/systemctl", &["enable", "hirsel.service"])?;
    if config.print_pin {
        let code = read_pairing_code(&config.state, PIN_WAIT)?;
        println!("{code}");
    }
    Ok(())
}
