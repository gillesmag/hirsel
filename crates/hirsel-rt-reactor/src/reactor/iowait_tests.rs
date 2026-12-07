use super::*;

#[cfg(target_os = "linux")]
const IOWAIT_WORKER_ENV: &str = "HIRSEL_IOWAIT_PRESSURE_WORKER";
#[cfg(target_os = "linux")]
const IOWAIT_READY_ENV: &str = "HIRSEL_IOWAIT_PRESSURE_READY";

#[cfg(target_os = "linux")]
fn idle_cq_wait_worker() -> ! {
    let ring = Uring::open().unwrap();
    // Arm 64 idle multishot receives, as a shared receive's sockets have.
    let arrivals = Arc::<uring::recv::Arrivals>::default();
    let _idle: Vec<_> = (0..64u64)
        .map(|n| {
            let (socket, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            ring.receive_add(n + 1, n, 0, Arc::new(socket.into()), arrivals.clone())
                .unwrap();
            peer
        })
        .collect();
    // Arm them and the completion ring's idle multishot poll, then wait on
    // the CQ.
    ring.enter(Some(0));
    if let Some(path) = std::env::var_os(IOWAIT_READY_ENV) {
        std::fs::write(path, b"ready").unwrap();
    }
    loop {
        let _ = ring.ring.submit(1, None);
    }
}

#[cfg(target_os = "linux")]
struct KillOnDrop(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
fn io_pressure_some_total(path: &std::path::Path) -> u64 {
    let pressure = std::fs::read_to_string(path).unwrap();
    pressure
        .lines()
        .find(|line| line.starts_with("some "))
        .unwrap()
        .split_whitespace()
        .find_map(|field| field.strip_prefix("total="))
        .unwrap()
        .parse()
        .unwrap()
}

/// An idle reactor blocked in a CQ wait does not count as iowait.
#[cfg(target_os = "linux")]
#[test]
fn an_idle_reactor_blocked_in_a_cq_wait_is_not_iowait() {
    const FEAT_NO_IOWAIT: u32 = 1 << 17;
    if std::env::var_os(IOWAIT_WORKER_ENV).is_some() {
        idle_cq_wait_worker();
    }
    if io_uring_features().is_none_or(|features| features & FEAT_NO_IOWAIT == 0) {
        eprintln!("kernel lacks IORING_FEAT_NO_IOWAIT");
        return;
    }
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let unit = format!("hirsel-iowait-{unique}");
    let ready = std::env::temp_dir().join(format!("hirsel-iowait-ready-{unique}"));
    let child = std::process::Command::new("systemd-run")
        .arg("--user")
        .arg("--scope")
        .arg("--quiet")
        .arg("--unit")
        .arg(&unit)
        .arg(std::env::current_exe().unwrap())
        .arg("reactor::tests::iowait_tests::an_idle_reactor_blocked_in_a_cq_wait_is_not_iowait")
        .arg("--exact")
        .env(IOWAIT_WORKER_ENV, "1")
        .env(IOWAIT_READY_ENV, &ready)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => KillOnDrop(child),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!("systemd-run unavailable: {error}");
            return;
        }
        Err(error) => panic!("systemd-run failed to start: {error}"),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !ready.exists() && std::time::Instant::now() < deadline {
        if child.0.try_wait().unwrap().is_some() {
            eprintln!("systemd user scope unavailable for {unit}");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !ready.exists() {
        panic!("idle CQ wait worker did not arm in {unit}");
    }
    let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", child.0.id())).unwrap();
    let scope = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap()
        .trim();
    let pressure = std::path::PathBuf::from(format!("/sys/fs/cgroup{scope}/io.pressure"));
    let before = io_pressure_some_total(&pressure);
    let start = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(1));
    let after = io_pressure_some_total(&pressure);
    let elapsed = start.elapsed().as_micros();
    let per_second = (after - before) as u128 * 1_000_000 / elapsed;
    drop(child);
    let _ = std::fs::remove_file(ready);
    eprintln!(
        "scope io.pressure some total before={before} after={after} charge_per_second={per_second}us"
    );
    assert!(
        per_second < 50_000,
        "an idle CQ wait charged {per_second}us/s of cgroup iowait"
    );
}
