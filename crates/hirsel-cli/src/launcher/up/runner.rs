//! A single system-managed compiler slot. Only its supervisor receives TLS
//! credentials and admission authority. The compiler runs on a fresh tmpfs.
use super::{Error, fs, install_file, run, unit_exe};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

const SUPERVISOR: &str = "hirsel-runner.service";
const ATTEMPT: &str = "hirsel-test-attempt.service";
const VOLUME: &str = "run-hirselwork.mount";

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

pub(super) fn install(dir: &Path, exe: &Path) -> Result<(), Error> {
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
    install_file(dir, VOLUME, include_str!("volume.mount"))?;
    install_file(
        dir,
        ATTEMPT,
        &include_str!("attempt.service").replace("@COMPILER@", &exe).replace("@COLLECT@", if signing {"Environment=HIRSEL_TEST_COLLECT_VERDICTS=1 HIRSEL_TEST_DEPOT=/var/cache/hirsel-runner\nOpenFile=/var/lib/hirsel-runner/collected:test-collection:append"} else {""}),
    )?;
    install_file(
        dir,
        SUPERVISOR,
        &include_str!("supervisor.service")
            .replace("@COMPILER@", &exe)
            .replace("@CREDENTIALS@", &signing_credentials),
    )?;
    install_file(
        Path::new("/etc/polkit-1/rules.d"),
        "49-hirsel-runner.rules",
        include_str!("supervisor.rules"),
    )?;
    run("/usr/bin/systemctl", &["daemon-reload"])?;
    run("/usr/bin/systemctl", &["enable", "--now", SUPERVISOR])
}
