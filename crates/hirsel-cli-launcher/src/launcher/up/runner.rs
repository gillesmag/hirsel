//! A single system-managed compiler slot. Only its supervisor receives TLS
//! credentials and admission authority. The compiler runs on a fresh tmpfs.
use super::{Error, fs, read_system_tool, run, unit_exe};
use hirsel_config_schema::runner_profile::{self, RunnerProfileV1};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

const SUPERVISOR: &str = "hirsel-runner.service";
const ATTEMPT: &str = "hirsel-test-attempt.service";
const VOLUME: &str = "run-hirselwork.mount";
const CONFIG: &str = "/etc/hirsel-runner";
const SYSTEMCTL: &str = "/usr/bin/systemctl";

mod revision;

pub(super) fn check_role(dir: &Path, runner: bool) -> Result<(), Error> {
    let (state, units): (_, &[&str]) = if runner {
        (
            super::STATE,
            &[
                "hirsel.service",
                "hirsel-fleet-control.service",
                "hirsel-http.socket",
                "hirsel-https.socket",
                "hirsel-quic.socket",
            ],
        )
    } else {
        ("/var/lib/hirsel-runner", &[SUPERVISOR, ATTEMPT, VOLUME])
    };
    if Path::new(state).try_exists()? {
        return Err(format!("host already has state for the other role at {state}").into());
    }
    for unit in units {
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed system tool, run in the operator's own session"
        )]
        let show = Command::new("/usr/bin/systemctl")
            .args(["show", "-p", "LoadState", "--value", unit])
            .output()?;
        if fs::symlink_metadata(dir.join(unit)).is_ok() || show.stdout != b"not-found\n" {
            return Err(format!("host role conflicts with {unit}").into());
        }
    }
    Ok(())
}

fn operator_owned(path: &Path) -> Result<(), Error> {
    let meta = fs::symlink_metadata(path)?;
    if meta.uid() != 0 || meta.mode() & 0o022 != 0 || !(meta.is_dir() || meta.is_file()) {
        return Err(format!(
            "expected an operator-owned file or directory at {}",
            path.display()
        )
        .into());
    }
    Ok(())
}

pub(super) fn install(dir: &Path, exe: &Path, profile_path: Option<&Path>) -> Result<(), Error> {
    let profile = runner_profile::load(profile_path)?;
    check_host_limits(&profile)?;
    let install = hirsel_core_driver::installation::Installed::discover(exe)?
        .ok_or("install the target-native Hirsel toolchain before provisioning a runner")?;
    for path in exe
        .ancestors()
        .chain(Path::new("/etc/hirsel-runner").ancestors())
    {
        operator_owned(path)?;
    }
    let mut directories = vec![install.root.clone()];
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if fs::symlink_metadata(&path)?.is_symlink() {
                if !path.canonicalize()?.starts_with(&install.root) {
                    return Err(format!(
                        "toolchain link leaves the approved installation: {}",
                        path.display()
                    )
                    .into());
                }
            } else {
                operator_owned(&path)?;
                if path.is_dir() {
                    directories.push(path);
                }
            }
        }
    }
    let signing = Path::new("/etc/hirsel-runner/verdict.hcfg").try_exists()?;
    let mut signing_files = Vec::new();
    if signing {
        signing_files.extend(["verdict.hcfg", "signing_key"]);
        if Path::new("/etc/hirsel-runner/depot-token").try_exists()? {
            signing_files.push("depot-token");
        }
    }
    for name in ["tokens", "tls.pem", "tls.key"]
        .into_iter()
        .chain(signing_files.iter().copied())
    {
        let path = Path::new("/etc/hirsel-runner").join(name);
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file()
            || meta.uid() != 0
            || meta.mode() & (if name == "tls.pem" { 0o022 } else { 0o077 }) != 0
        {
            return Err(format!("invalid ownership or permissions on {}", path.display()).into());
        }
    }
    let exe = unit_exe(exe)?;
    let signing_credentials = if signing {
        "LoadCredential=verdict.hcfg:/etc/hirsel-runner/verdict.hcfg\nLoadCredential=signing_key:/etc/hirsel-runner/signing_key"
    } else {
        ""
    };
    let signing_credentials = if signing_files.contains(&"depot-token") {
        format!("{signing_credentials}\nLoadCredential=depot-token:/etc/hirsel-runner/depot-token")
    } else {
        signing_credentials.to_owned()
    };
    let supervisor = include_str!("supervisor.service")
        .replace("@CREDENTIALS@", &signing_credentials)
        .replace("@COMPILER@", &exe);
    let (attempt, volume) = worker_units(&exe, signing, &profile);
    revision::install(
        dir,
        [
            supervisor,
            attempt,
            volume,
            runner_profile::canonical(&profile),
            include_str!("supervisor.rules").into(),
        ],
    )
}

fn provision_users() -> Result<(), Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let mut add = Command::new("/usr/bin/systemd-sysusers")
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    let wrote = add.stdin.take().unwrap().write_all(
        b"u hirsel-test - \"Hirsel test compiler\"\nu hirsel-runner - \"Hirsel test supervisor\"\n",
    );
    let status = add.wait()?;
    wrote?;
    if !status.success() {
        return Err("systemd-sysusers could not provision runner identities".into());
    }
    Ok(())
}

fn worker_units(exe: &str, signing: bool, p: &RunnerProfileV1) -> (String, String) {
    let mut attempt = include_str!("attempt.service").replace("@COLLECT@", if signing {
        "Environment=HIRSEL_TEST_COLLECT_VERDICTS=1 HIRSEL_TEST_DEPOT=/var/cache/hirsel-runner\nOpenFile=/var/lib/hirsel-runner/collected:test-collection:append"
    } else { "" });
    for (token, value) in [
        ("@EXECUTION_MS@", p.execution_ms),
        ("@STOP_MS@", p.stop_ms),
        ("@MEMORY_BYTES@", p.memory_bytes),
        ("@CPU_PERCENT@", p.cpu_percent),
        ("@TASKS@", p.tasks),
        ("@NOFILE@", p.nofile),
        ("@FILE_BYTES@", p.file_bytes),
    ] {
        attempt = attempt.replace(token, &value.to_string());
    }
    let volume = include_str!("volume.mount")
        .replace("@SCRATCH_BYTES@", &p.scratch_bytes.to_string())
        .replace("@SCRATCH_INODES@", &p.scratch_inodes.to_string());
    (attempt.replace("@COMPILER@", exe), volume)
}

fn check_host_limits(profile: &RunnerProfileV1) -> Result<(), Error> {
    // SAFETY: sysconf reads the host's fixed page size without pointer arguments.
    let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })?;
    if page_size == 0 || !profile.scratch_bytes.is_multiple_of(page_size) {
        return Err(format!(
            "scratch_bytes must be a positive multiple of {page_size} on this host"
        )
        .into());
    }
    let nr_open = crate::host::system_nofile_limit()?;
    if profile.nofile > nr_open
        || [profile.nofile, profile.file_bytes]
            .into_iter()
            .any(|limit| u128::from(limit) >= libc::RLIM_INFINITY as u128)
    {
        return Err("runner profile exceeds the host's finite rlimits".into());
    }
    let slice = read_system_tool(
        SYSTEMCTL,
        &["show", "-p", "ControlGroup", "--value", "system.slice"],
    )?;
    if slice.trim() != "/system.slice" {
        return Err("runner requires the system manager's system.slice cgroup".into());
    }
    let controllers = fs::read_to_string("/sys/fs/cgroup/system.slice/cgroup.controllers")?;
    let disabled = read_system_tool(
        SYSTEMCTL,
        &[
            "show",
            "-p",
            "DisableControllers",
            "--value",
            "system.slice",
        ],
    )?;
    for controller in ["cpu", "memory", "pids"] {
        if !controllers
            .split_whitespace()
            .any(|name| name == controller)
            || disabled.split_whitespace().any(|name| name == controller)
        {
            return Err(format!(
                "runner requires the {controller} cgroup controller in system.slice"
            )
            .into());
        }
    }
    Ok(())
}
