//! Exercise the generated Linux Front entry with real Unix and TCP listeners.
#![cfg(target_os = "linux")]
use crate::{Backend, DefPath, terminal_fixture::product_in_package};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    os::{
        fd::OwnedFd,
        unix::{fs::MetadataExt, net::UnixStream, process::ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

const FRONT: &str = r#"
fn gate(mut listener: UnixListener) waits {
    let peer = result.unwrap(host.accept_unix(mut listener, Never))
    let _ = take peer
}

fn wake(input: Stdin, marker: u8) waits {
    let mut record: Bytes = list.with_capacity(128)
    assert(result.unwrap(stdin.read(input, mut record, Never)) == 128)
    assert(record[44] == marker)
    assert(record[0] == 1u8 && record[1] == 0u8 && record[2] == 0u8 && record[3] == 0u8)
}

pub fn main(reload_wake: Stdin, life: Process, net: Net, out: Stdout) -> Result[(), Exit] waits {
    let mut ctl = result.unwrap(host.listen_unix(net, "control", "reload.sock", 4))
    let mut origin = result.unwrap(host.listen_unix(net, "origin", "front.sock", 4))
    let (take v4, a) = result.unwrap(host.listen(net, Addr(ip: V4(127, 0, 0, 1), port: 0), 4))
    let (take v6, b) = result.unwrap(host.listen(net, Addr(ip: V6(0, 0, 0, 0, 0, 0, 0, 1), port: 0), 4))
    result.unwrap(stdout.write(out, "ready \(a.port) \(b.port)\n"))
    gate(mut ctl)
    wake(reload_wake, 1)
    result.unwrap(stdout.write(out, "first\n"))
    gate(mut origin)
    wake(reload_wake, 2)
    result.unwrap(stdout.write(out, "second\n"))
    wake(reload_wake, 3)
    result.unwrap(stdout.write(out, "third\n"))
    host.stopped(life)
    let _ = take v4
    let _ = take v6
    Ok(())
}
"#;

struct Service {
    child: Child,
    out: BufReader<UnixStream>,
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
    }
}

impl Service {
    fn start(image: &Path, arg: &str) -> Self {
        let (reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let child = Command::new(image)
            .arg(arg)
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .spawn()
            .unwrap();
        Self {
            child,
            out: BufReader::new(reader),
        }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        assert_ne!(self.out.read_line(&mut line).unwrap(), 0, "Front exited");
        line.trim_end().to_owned()
    }

    fn wait(&mut self) -> std::process::ExitStatus {
        let mut line = String::new();
        assert_eq!(self.out.read_line(&mut line).unwrap(), 0, "{line}");
        self.child.wait().unwrap()
    }

    fn signal(&self, signal: i32) {
        // SAFETY: this test owns and has not reaped the child.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    fn marked_hup(&self, marker: usize) {
        // Linux retains the siginfo of the first pending standard signal.
        let value = libc::sigval {
            sival_ptr: marker as *mut _,
        };
        assert_eq!(
            unsafe { libc::sigqueue(self.child.id() as i32, libc::SIGHUP, value) },
            0
        );
    }

    fn proc(&self, name: &str) -> PathBuf {
        proc(self.child.id(), name)
    }

    fn hup_pending(&self) -> bool {
        hup_pending(self.child.id())
    }

    fn listeners(&self) -> BTreeMap<String, PathBuf> {
        listeners(self.child.id())
    }
}

fn proc(pid: u32, name: &str) -> PathBuf {
    Path::new("/proc").join(pid.to_string()).join(name)
}

fn hup_pending(pid: u32) -> bool {
    let status = fs::read_to_string(proc(pid, "status")).unwrap();
    let pending = status
        .lines()
        .find_map(|s| s.strip_prefix("ShdPnd:"))
        .unwrap();
    u64::from_str_radix(pending.trim(), 16).unwrap() & (1 << (libc::SIGHUP - 1)) != 0
}

/// Each listening socket the process holds, by FD number.
fn listeners(pid: u32) -> BTreeMap<String, PathBuf> {
    let mut listening = HashSet::new();
    for table in ["net/tcp", "net/tcp6", "net/unix"] {
        let unix = table == "net/unix";
        for line in fs::read_to_string(proc(pid, table))
            .unwrap()
            .lines()
            .skip(1)
        {
            let row: Vec<_> = line.split_whitespace().collect();
            if row[3] == (if unix { "00010000" } else { "0A" }) {
                let inode = row[if unix { 6 } else { 9 }];
                listening.insert(PathBuf::from(format!("socket:[{inode}]")));
            }
        }
    }
    fs::read_dir(proc(pid, "fd"))
        .unwrap()
        .filter_map(|row| {
            let fd = row.unwrap();
            let target = fs::read_link(fd.path()).ok()?;
            listening
                .contains(&target)
                .then(|| (fd.file_name().into_string().unwrap(), target))
        })
        .collect()
}

fn identity(path: &Path) -> (u64, u64) {
    let st = fs::metadata(path).unwrap();
    (st.dev(), st.ino())
}

fn connect_unix(path: &Path) -> std::io::Result<UnixStream> {
    let parent = fs::File::open(path.parent().expect("socket directory"))?;
    let via = hirsel_host_tools::fd_path(&parent)?.join(path.file_name().expect("socket name"));
    UnixStream::connect(via)
}

#[test]
fn direct_front_coalesces_hup_and_retains_its_listeners() {
    let dir = tempfile::tempdir().unwrap();
    let control = dir.path().join("control");
    let origin = dir.path().join("origin");
    fs::create_dir(&control).unwrap();
    fs::create_dir(&origin).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&control, fs::Permissions::from_mode(0o700)).unwrap();
    let control_socket = control.join("reload.sock");
    let public_socket = origin.join("front.sock");
    let entry = DefPath::from_full("hirsel.ai/front@1/main/main").unwrap();
    let product = product_in_package(dir.path(), FRONT, &entry);
    let mut options = crate::test_fixtures::native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        dir.path(),
    );
    options.standalone = true;
    for name in ["Net", "Process", "Stdin", "Stdout"] {
        options.grant_mask |= 1 << hirsel_pkg::grant::kind(name).unwrap();
    }
    options.net_rules = [
        "UnixListen control reload.sock",
        "UnixListen origin front.sock",
        "Listen 127.0.0.1/32 0-65535",
        "Listen ::1/128 0-65535",
    ]
    .map(|rule| hirsel_core_net::GrantRule::parse(rule).unwrap())
    .into();
    options.unix_roots = [("control", &control), ("origin", &origin)]
        .map(|(name, path)| (name.to_owned(), path.to_str().unwrap().to_owned()))
        .into();

    let image = product.build(&entry, &options).unwrap().executable.clone();
    let mut service = Service::start(&image, "--serve");
    let ready = service.line();
    let ports: Vec<_> = ready.split_whitespace().collect();
    assert_eq!(ports[0], "ready");
    let addresses = [
        format!("127.0.0.1:{}", ports[1]),
        format!("[::1]:{}", ports[2]),
    ];
    let ids = || [identity(&control_socket), identity(&public_socket)];
    let bound = ids();
    let sockets = service.listeners();
    assert_eq!(sockets.len(), 4, "{sockets:?}");
    let executable = identity(&service.proc("exe"));
    assert_eq!(executable, identity(&image));

    service.marked_hup(1);
    for _ in 0..8 {
        service.signal(libc::SIGHUP);
    }
    assert!(service.hup_pending());
    drop(connect_unix(&control_socket).unwrap());
    assert_eq!(service.line(), "first");
    assert!(!service.hup_pending());

    // The coordinator is processing the first wake and has no read in flight.
    service.marked_hup(2);
    for _ in 0..3 {
        service.signal(libc::SIGHUP);
    }
    assert!(service.hup_pending());
    drop(connect_unix(&public_socket).unwrap());
    assert_eq!(service.line(), "second");
    assert!(!service.hup_pending());
    assert_eq!(ids(), bound);
    assert_eq!(service.listeners(), sockets);
    assert_eq!(identity(&service.proc("exe")), executable);
    for address in addresses {
        drop(std::net::TcpStream::connect(address).unwrap());
    }

    service.marked_hup(3);
    assert_eq!(service.line(), "third");
    service.signal(libc::SIGHUP);
    assert!(service.hup_pending());
    service.signal(libc::SIGTERM);
    assert!(service.wait().success());

    let ordinary_hup = |image: &Path, arg| {
        fs::remove_file(&public_socket).unwrap();
        fs::remove_file(&control_socket).unwrap();
        let mut ordinary = Service::start(image, arg);
        assert!(ordinary.line().starts_with("ready "));
        ordinary.signal(libc::SIGHUP);
        assert_eq!(ordinary.wait().signal(), Some(libc::SIGHUP));
    };
    ordinary_hup(&image, "--check-config");
    let source = FRONT.replace("reload_wake", "user_input");
    let unreserved = product_in_package(dir.path(), &source, &entry);
    let ordinary = unreserved.build(&entry, &options).unwrap();
    ordinary_hup(&ordinary.executable, "--serve");
}

#[path = "front_hup_law.rs"]
mod front_hup_law;
