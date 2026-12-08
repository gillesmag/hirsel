//! Install the service and its public sockets in the system manager.
use crate::operator_cli::pairing::Invitation;
use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Error = Box<dyn std::error::Error>;
pub const STATE: &str = "/var/lib/hirsel";
pub(crate) const KEY_CONFIG: &str = "/var/lib/hirsel-credentials";
pub(crate) const DEFAULT_UNITS: &str = "/etc/systemd/system";
pub(crate) const FLEET_CONTROL_UNIT: &str = "hirsel-fleet-control.service";
const HOST_UNIT: &str = "hirsel.service";
const HTTP_SOCKET: &str = "hirsel-http.socket";
const MANAGED_HEADER: &str = "# Managed by hirsel up\n";
const INVITATION_WAIT: Duration = Duration::from_secs(5);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Public edge ports installed for socket activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ports {
    pub http: u16,
    pub https: Option<u16>,
    pub(crate) quic: Option<u16>,
}

impl Ports {
    pub(crate) const DEFAULT: Self = Self {
        http: 80,
        https: Some(443),
        quic: Some(443),
    };

    pub fn parse(spec: &str) -> Result<Self, Error> {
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

    pub fn sockets(self) -> Vec<(&'static str, &'static str, u16)> {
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
    invitation: Option<PathBuf>,
    join: Option<String>,
    runner: bool,
    runner_profile: Option<PathBuf>,
}

impl UpConfig {
    fn parse(options: &[hirsel_cli_args::UpOption]) -> Result<Self, Error> {
        use hirsel_cli_args::UpOption;
        let mut state: Option<PathBuf> = None;
        let mut units: Option<PathBuf> = None;
        let mut ports: Option<Ports> = None;
        let mut fleet_listen: Option<SocketAddr> = None;
        let mut invitation = None;
        let mut join: Option<String> = None;
        let mut runner = false;
        let mut runner_profile = None;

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
                UpOption::Invitation(path) => invitation = Some(PathBuf::from(path)),
                UpOption::Join(token) => join = Some(token.clone()),
                UpOption::HostRole(role) if role == "runner" => runner = true,
                UpOption::HostRole(_) => return Err("unknown host role (expected runner)".into()),
                UpOption::RunnerProfile(path) => runner_profile = Some(PathBuf::from(path)),
            }
        }

        if runner_profile.is_some() && (!runner || join.is_some()) {
            return Err(
                "--runner-profile requires --role runner and cannot be used with --join".into(),
            );
        }
        if runner {
            if join.is_some() {
                return Err("--role runner and --join cannot be combined".into());
            }
            if state.is_some() || ports.is_some() || fleet_listen.is_some() || invitation.is_some()
            {
                return Err(
                    "--role runner cannot be combined with --state, --ports, --fleet-listen or --invitation"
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
            invitation,
            join,
            runner,
            runner_profile,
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
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        return Err(format!("{program} {} exited {status}", args.join(" ")).into());
    }
    Ok(())
}

fn read_system_tool(program: &str, args: &[&str]) -> Result<String, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(format!("{program} {} exited {}", args.join(" "), output.status).into());
    }
    Ok(String::from_utf8(output.stdout)?)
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
    publish_install_file(dir, name, contents.as_bytes(), 0o644, replace)?;
    Ok(true)
}

fn publish_install_file(
    dir: &Path,
    name: &str,
    contents: &[u8],
    mode: u32,
    replace: bool,
) -> io::Result<()> {
    let path = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(contents)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    let (_, staged) = tmp.into_parts();
    if replace {
        hirsel_durable_publish::durable_publish(&staged, &path)?;
    } else {
        hirsel_durable_publish::durable_publish_new(&staged, &path)?;
    }
    staged.keep()?;
    Ok(())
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
    let specs = ports.sockets();
    let required_sockets: Vec<String> = specs
        .iter()
        .map(|(name, _, _)| format!("hirsel-{name}.socket"))
        .collect();
    let peers = required_sockets[1..].join(" ");
    for ((name, kind, port), unit) in specs.into_iter().zip(&required_sockets) {
        let propagation = if unit == HTTP_SOCKET && !peers.is_empty() {
            format!("PropagatesStopTo={peers}\n")
        } else {
            String::new()
        };
        let body = format!(
            "{MANAGED_HEADER}[Unit]\nDescription=Hirsel {name} socket\n{propagation}\n[Socket]\nListen{kind}=[::]:{port}\nBindIPv6Only=both\nFileDescriptorName={name}\nService=hirsel.service\n"
        );
        result.push((unit.clone(), body));
    }
    let sockets = required_sockets.join(" ");
    let mut requires = required_sockets;
    let mut bucket_environment = String::new();
    if let Some(listen) = fleet_listen {
        let names = crate::operator_cli::fleet_settings::CONTROLLER_SETTINGS
            .map(|(_, name, _)| name)
            .join(" ");
        bucket_environment = format!("PassEnvironment={names}\n");
        let fleet_body = format!(
            r#"{MANAGED_HEADER}[Unit]
Description=Hirsel Fleet controller
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=60s
StartLimitBurst=5

[Service]
Type=exec
User=hirsel
Group=hirsel
{state_dirs}{bucket_environment}Environment=XDG_CONFIG_HOME={KEY_CONFIG}
StateDirectoryMode=0700
WorkingDirectory={working_dir}
UMask=0077
Restart=always
RestartPreventExitStatus=2 64 65 66 78
RestartSec=2
StandardError=journal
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
ExecStartPost="{exe_escaped}" host ready --state "{state_escaped}" --fleet-only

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
{state_dirs}{bucket_environment}Environment=XDG_CONFIG_HOME={KEY_CONFIG}
StateDirectoryMode=0700
WorkingDirectory={working_dir}
UMask=0077
Delegate=yes
DelegateSubgroup=hirsel-launcher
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

fn socket_properties(unit: &str) -> Result<String, Error> {
    read_system_tool(
        "/usr/bin/systemctl",
        &[
            "show",
            "-p",
            "ActiveState",
            "-p",
            "FragmentPath",
            "-p",
            "Listen",
            "-p",
            "BindIPv6Only",
            unit,
        ],
    )
}

fn active_listener(
    properties: &str,
    unit_path: &Path,
    kind: &str,
    port: u16,
) -> Result<bool, Error> {
    let value = |key| properties.lines().find_map(|line| line.strip_prefix(key));
    if value("ActiveState=") != Some("active")
        || value("BindIPv6Only=") != Some("both")
        || value("Listen=") != Some(format!("[::]:{port} ({kind})").as_str())
    {
        return Ok(false);
    }
    let loaded = value("FragmentPath=").unwrap_or_default();
    Ok(!loaded.is_empty() && Path::new(loaded).canonicalize()? == unit_path.canonicalize()?)
}

fn check_ports(
    units_dir: &Path,
    ports: Ports,
    properties: impl Fn(&str) -> Result<String, Error>,
) -> Result<(), Error> {
    for (name, kind, port) in ports.sockets() {
        let unit = format!("hirsel-{name}.socket");
        let path = units_dir.join(&unit);
        let managed = match fs::read(&path) {
            Ok(existing) => is_hirsel_managed_unit(&unit, &existing),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if managed && active_listener(&properties(&unit)?, &path, kind, port)? {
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

fn hirsel_user() -> Result<(u32, u32), Error> {
    // SAFETY: getpwnam takes a NUL-terminated string and returns a static passwd pointer.
    let pw = unsafe { libc::getpwnam(c"hirsel".as_ptr()) };
    if pw.is_null() {
        return Err("system user hirsel was not created by systemd-sysusers".into());
    }
    // SAFETY: pw was checked non-null immediately above.
    Ok(unsafe { ((*pw).pw_uid, (*pw).pw_gid) })
}

fn transfer_joined_state(
    path: &Path,
    device: u64,
    set_owner: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.dev() != device || (!meta.is_dir() && meta.nlink() > 1) {
        return Err(io::Error::other(format!(
            "joined state contains a mount or hard link at {}",
            path.display()
        )));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            transfer_joined_state(&entry?.path(), device, set_owner)?;
        }
    }
    // Keep the staging root private to the installer until all children have moved.
    set_owner(path)
}

fn ensure_custom_state_dir(
    state: &Path,
    joined: bool,
    service_user: impl FnOnce() -> Result<(u32, u32), Error>,
    mut set_owner: impl FnMut(&Path, u32, u32) -> io::Result<()>,
) -> Result<(), Error> {
    if state_directory_rel(state).is_some() {
        return Ok(());
    }
    match fs::symlink_metadata(state) {
        Ok(meta) => {
            if joined
                && meta.is_dir()
                && meta.uid() == crate::operator::operator_uid()
                && meta.mode() & 0o077 == 0
            {
                let (uid, gid) = service_user()?;
                if meta.uid() != uid || meta.gid() != gid {
                    transfer_joined_state(state, meta.dev(), &mut |path| {
                        set_owner(path, uid, gid)
                    })?;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (uid, gid) = service_user()?;
            fs::create_dir_all(state)?;
            fs::set_permissions(state, fs::Permissions::from_mode(0o700))?;
            set_owner(state, uid, gid)?;
        }
        Err(error) => return Err(error.into()),
    }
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

fn read_invitation(state: &Path, timeout: Duration) -> Result<Invitation, Error> {
    let sock_path = state.join(crate::operator_cli::pairing::LOCAL_SOCKET);
    let deadline = Instant::now() + timeout;
    loop {
        let meta = match fs::symlink_metadata(&sock_path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if wait_for_pairing(deadline) {
                    continue;
                }
                return Err(format!(
                    "cannot issue pairing invitation: {} not found; configure host.operator_listen before using --invitation",
                    sock_path.display()
                )
                .into());
            }
            Err(e) => return Err(e.into()),
        };
        if !meta.file_type().is_socket() || meta.mode() & 0o777 != 0o600 {
            return Err(
                format!("{} must be a private mode-0600 socket", sock_path.display()).into(),
            );
        }
        let state_meta = fs::symlink_metadata(state)?;
        if !state_meta.is_dir() || state_meta.uid() != meta.uid() || state_meta.mode() & 0o077 != 0
        {
            return Err(format!(
                "{} must be a private directory owned by the service account",
                state.display()
            )
            .into());
        }
        let guard = EffectiveUserGuard::enter(meta.uid(), meta.gid())?;
        let socket = match UnixStream::connect(&sock_path) {
            Ok(socket) => socket,
            Err(e) => {
                drop(guard);
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && wait_for_pairing(deadline)
                {
                    continue;
                }
                return Err(e.into());
            }
        };
        if hirsel_host_tools::peer_uid(&socket)? != meta.uid() {
            return Err("pairing socket listener is owned by another user".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        socket.set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
        crate::host::disable_pairing_core_dumps()?;
        let result = Invitation::read(socket);
        drop(guard);
        match result {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && wait_for_pairing(deadline) => {
                continue;
            }
            result => return Ok(result?),
        }
    }
}

fn wait_for_pairing(deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    std::thread::sleep(remaining.min(Duration::from_millis(50)));
    Instant::now() < deadline
}

mod ready;
mod reconcile;
mod runner;

pub use ready::ready;

#[cfg(test)]
mod laws;

pub fn install(options: &[hirsel_cli_args::UpOption]) -> Result<(), Error> {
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
        return runner::install(dir, &exe, config.runner_profile.as_deref());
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
    let changes = reconcile::unit_changes(dir, &desired)?;
    check_ports(dir, config.ports, socket_properties)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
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
    if let Some(token) = config.join.as_deref() {
        super::joining::install(&config.state, token)?;
    }
    ensure_custom_state_dir(&config.state, joined, hirsel_user, |path, uid, gid| {
        std::os::unix::fs::lchown(path, Some(uid), Some(gid))
    })?;
    reconcile::reconcile_units(
        dir,
        &desired,
        changes,
        |args| run("/usr/bin/systemctl", args),
        read_system_tool,
    )?;
    if let Some(path) = &config.invitation {
        read_invitation(&config.state, INVITATION_WAIT)?.save(path)?;
    }
    Ok(())
}
