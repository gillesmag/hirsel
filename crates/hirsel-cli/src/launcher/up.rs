//! Install the service and its public sockets in the system manager.
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

type Error = Box<dyn std::error::Error>;
pub(crate) const STATE: &str = "/var/lib/hirsel";
pub(crate) const KEY_CONFIG: &str = "/var/lib/hirsel-credentials";
const UNITS: &str = "/etc/systemd/system";
const SOCKETS: &[(&str, &str, u16)] = &[
    ("http", "Stream", 80),
    ("https", "Stream", 443),
    ("quic", "Datagram", 443),
];

fn run(program: &str, args: &[&str]) -> Result<(), Error> {
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        return Err(format!("{program} {} exited {status}", args.join(" ")).into());
    }
    Ok(())
}

fn install_file(dir: &Path, name: &str, contents: &str) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    match fs::read(&path) {
        Ok(existing) if existing == contents.as_bytes() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} contains a different unit; inspect it before installing",
                    path.display()
                ),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(contents.as_bytes())?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    fs::File::open(dir)?.sync_all()
}

fn unit_exe(exe: &Path) -> Result<String, Error> {
    let exe = exe.to_str().ok_or("installation path must be UTF-8")?;
    if !exe.starts_with('/') || exe.chars().any(|c| c.is_control()) {
        return Err(
            "systemd needs an absolute installation path without control characters".into(),
        );
    }
    Ok(exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$"))
}

fn units(exe: &Path, joined: bool) -> Result<Vec<(String, String)>, Error> {
    let exe = unit_exe(exe)?;
    let mut result = Vec::new();
    let mut required = Vec::new();
    for &(name, kind, port) in SOCKETS {
        let unit = format!("hirsel-{name}.socket");
        let body = format!(
            "[Unit]\nDescription=Hirsel {name} socket\n\n[Socket]\nListen{kind}=[::]:{port}\nBindIPv6Only=both\nFileDescriptorName={name}\nService=hirsel.service\n"
        );
        required.push(unit.clone());
        result.push((unit, body));
    }
    let sockets = required.join(" ");
    let role = if joined { " --joined" } else { "" };
    let body = format!(
        r#"[Unit]
Description=Hirsel host
Requires={sockets}
After={sockets}

[Service]
Type=exec
User=hirsel
Group=hirsel
StateDirectory=hirsel hirsel-credentials
Environment=XDG_CONFIG_HOME={KEY_CONFIG}
StateDirectoryMode=0700
WorkingDirectory={STATE}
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
ExecStart="{exe}" host run{role}
ExecStartPost="{exe}" host ready

[Install]
WantedBy=multi-user.target
"#
    );
    result.push(("hirsel.service".into(), body));
    Ok(result)
}

fn check_ports() -> Result<(), Error> {
    for &(name, kind, port) in SOCKETS {
        let unit = format!("hirsel-{name}.socket");
        if Command::new("/usr/bin/systemctl")
            .args(["is-active", "--quiet", &unit])
            .status()?
            .success()
        {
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

mod runner;

pub(crate) fn install(options: &[hirsel_cli_args::UpOption]) -> Result<(), Error> {
    use hirsel_cli_args::UpOption::{HostRole, Join};
    let (runner, join) = match options {
        [] => (false, None),
        [Join(token)] => (false, Some(token.as_str())),
        [HostRole(role)] if role == "runner" => (true, None),
        [HostRole(_)] => return Err("unknown host role (expected runner)".into()),
        _ => return Err("--role runner and --join cannot be combined".into()),
    };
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
    let dir = Path::new(UNITS);
    let lock = fs::File::open(dir)?;
    lock.lock()?;
    runner::check_role(dir, runner)?;
    if runner {
        return runner::install(dir, &exe);
    }
    for name in ["fleet_control", "fleet_ask"] {
        if !crate::operator_cli::installed(name)?.is_file() {
            return Err(format!("install the complete Hirsel release (missing {name})").into());
        }
    }
    check_ports()?;
    let units = units(
        &exe,
        join.is_some() || Path::new(STATE).join("fleet/enrollment").try_exists()?,
    )?;
    for (name, body) in &units {
        match fs::read(dir.join(name)) {
            Ok(existing) if existing != body.as_bytes() => {
                return Err(format!("{name} contains a different unit").into());
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(token) = join {
        super::joining::install(Path::new(STATE), token)?;
    }
    for (name, body) in units {
        install_file(dir, &name, &body)?;
    }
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
    run("/usr/bin/systemctl", &["daemon-reload"])?;
    // Socket activation itself reserves the ports. A conflict fails this start
    // and systemd retains the conflicting listener for its original owner.
    run("/usr/bin/systemctl", &["start", "hirsel.service"]).map_err(|error| {
        format!("{error}; inspect journalctl -u hirsel.service and the hirsel socket units")
    })?;
    run("/usr/bin/systemctl", &["enable", "hirsel.service"])
}

/// ExecStartPost runs as the service UID. A completed start has answers from
/// both durable stores. The manager owns the service startup deadline.
pub(crate) fn ready() -> Result<(), Error> {
    use crate::operator::{self, Answer, Ask};
    let state = Path::new(STATE);
    let enrollment = state
        .join("fleet/enrollment")
        .try_exists()?
        .then(|| super::joining::Enrollment::read(state))
        .transpose()?;
    let helper = crate::operator_cli::installed("fleet_ask")?;
    loop {
        if let Ok(mut conn) = operator::connect(state) {
            if let Some(enrollment) = &enrollment {
                return enrollment.apply(&mut conn);
            }
            conn.send(&Ask::Identify)?;
            if matches!(conn.recv()?, Some(Answer::Catalog(..)))
                && state.join("fleet.sock").exists()
            {
                let mut cmd = Command::new(&helper);
                cmd.current_dir(state).args(["status", "json"]);
                hirsel_launch::services(&helper)?.designate(&mut cmd)?;
                let answer = cmd.output()?;
                if answer.status.success() {
                    return Ok(());
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
