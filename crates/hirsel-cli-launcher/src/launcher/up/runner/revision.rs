use super::{
    ATTEMPT, CONFIG, Error, SUPERVISOR, SYSTEMCTL, VOLUME, fs, provision_users, read_system_tool,
    run,
};
use crate::launcher::up::{is_hirsel_managed_unit, publish_install_file};
use hirsel_durable_publish::sync_dir;
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const PROFILE: &str = "profile.hcfg";
const LOCK: &str = "admission.lock";
const RECOVERY: &str = "install-recovery.json";
const INSTALLING: &str = "installing";
const RULES: &str = "/etc/polkit-1/rules.d";
const POLICY: &str = "49-hirsel-runner.rules";
const BUSY: &str = "RunnerBusy: runner installation or attempt custody is active";
const LEGACY: &str =
    "RunnerBusy: drain and explicitly stop the pre-profile hirsel-runner.service before conversion";

type Files<'a> = [(&'a Path, &'static str, u32); 5];

#[derive(Serialize, Deserialize)]
struct Revision {
    units: PathBuf,
    was_active: bool,
    contents: [Option<Vec<u8>>; 5],
}

fn open_fence(dir: &Path) -> io::Result<File> {
    let path = dir.join(LOCK);
    let open = || {
        File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
    };
    match open() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match publish_install_file(dir, LOCK, b"", 0o644, false) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                other => other?,
            }
            open()
        }
        other => other,
    }
}

fn present(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0 => {
            fs::read(path).map(Some)
        }
        Ok(_) => Err(io::Error::other(format!(
            "expected an operator-owned file at {}",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn property(unit: &str, name: &str) -> Result<String, Error> {
    read_system_tool(SYSTEMCTL, &["show", "-p", name, "--value", unit])
}

fn active() -> Result<bool, Error> {
    match property(SUPERVISOR, "ActiveState")?.trim() {
        "active" => Ok(true),
        "inactive" | "failed" => Ok(false),
        _ => Err(BUSY.into()),
    }
}

fn running_with_profile() -> Result<bool, Error> {
    let pid: std::num::NonZeroU32 = property(SUPERVISOR, "MainPID")?.trim().parse()?;
    // A daemon-reload can change ExecStart without changing the running process.
    let command = crate::host::process_command_line(pid)?;
    let mut args = command.split(|&byte| byte == 0).skip(1);
    Ok(args.next() == Some(b"host")
        && args.next() == Some(b"test-runner")
        && args
            .next()
            .is_some_and(|path| path.ends_with(b"/runner-profile.hcfg")))
}

fn replaceable() -> Result<bool, Error> {
    if !property(SUPERVISOR, "Job")?.trim().is_empty() {
        return Err(BUSY.into());
    }
    match property(SUPERVISOR, "ActiveState")?.trim() {
        "active" if running_with_profile()? => Ok(true),
        "inactive" => Ok(false),
        "failed" if property(SUPERVISOR, "ExecStart")?.contains("/runner-profile.hcfg") => {
            Ok(false)
        }
        "active" | "failed" => Err(LEGACY.into()),
        _ => Err(BUSY.into()),
    }
}

fn require_empty_custody() -> Result<(), Error> {
    for unit in [ATTEMPT, VOLUME] {
        if !matches!(property(unit, "ActiveState")?.trim(), "inactive" | "failed")
            || !property(unit, "Job")?.trim().is_empty()
        {
            return Err(BUSY.into());
        }
    }
    let cgroup = "/sys/fs/cgroup/system.slice/hirsel-test-attempt.service/cgroup.events";
    match fs::read_to_string(cgroup) {
        Ok(events) if events.lines().any(|line| line == "populated 0") => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => return Err(BUSY.into()),
        Err(e) => return Err(e.into()),
    }
    for path in [
        "/run/hirsel-runner/input",
        "/var/lib/hirsel-runner/collected",
    ] {
        if Path::new(path).try_exists()? {
            return Err(BUSY.into());
        }
    }
    match fs::read_dir("/run/hirsel-runner") {
        Ok(entries) => {
            for entry in entries {
                if entry?.file_name() != LOCK {
                    return Err(BUSY.into());
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn snapshot(files: &Files<'_>, desired: &[String; 5]) -> Result<[Option<Vec<u8>>; 5], Error> {
    let mut previous = std::array::from_fn(|_| None);
    for (i, ((dir, name, _), desired)) in files.iter().zip(desired).enumerate() {
        let path = dir.join(name);
        let old = present(&path)?;
        if let Some(bytes) = &old
            && bytes != desired.as_bytes()
            && !is_hirsel_managed_unit(name, bytes)
        {
            if *name != PROFILE {
                return Err(format!(
                    "{} contains a different file; inspect it before installing",
                    path.display()
                )
                .into());
            }
            hirsel_config_schema::runner_profile::load(Some(&path))?;
        }
        previous[i] = old;
    }
    Ok(previous)
}

fn unchanged(previous: &[Option<Vec<u8>>; 5], desired: &[String; 5]) -> bool {
    previous
        .iter()
        .zip(desired)
        .all(|(old, new)| old.as_deref() == Some(new.as_bytes()))
}

fn remove(dir: &Path, name: &str) -> io::Result<()> {
    match fs::remove_file(dir.join(name)) {
        Ok(()) => sync_dir(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn guard(config: &Path) -> io::Result<()> {
    if !config.join(INSTALLING).try_exists()? {
        publish_install_file(config, INSTALLING, b"", 0o600, false)?;
    }
    Ok(())
}

fn start() -> Result<(), Error> {
    run(SYSTEMCTL, &["start", SUPERVISOR])?;
    if !active()? || !running_with_profile()? {
        return Err("Runner supervisor failed to reach readiness".into());
    }
    Ok(())
}

fn restore(files: &Files<'_>, old: &Revision) -> Result<(), Error> {
    let config = Path::new(CONFIG);
    guard(config)?;
    if property(SUPERVISOR, "ActiveState")?.trim() != "inactive"
        || !property(SUPERVISOR, "Job")?.trim().is_empty()
    {
        run(SYSTEMCTL, &["stop", SUPERVISOR])?;
    }
    // Restore the supervisor last. Its on-disk activation condition guards
    // a reboot while the attempt unit and installed profile are being restored.
    for ((dir, name, mode), contents) in files.iter().zip(&old.contents).rev() {
        match contents {
            Some(contents) => {
                publish_install_file(dir, name, contents, *mode, dir.join(name).try_exists()?)?
            }
            None => remove(dir, name)?,
        }
    }
    run(SYSTEMCTL, &["daemon-reload"])?;
    remove(config, INSTALLING)?;
    if old.was_active {
        start()?;
    }
    remove(config, RECOVERY)?;
    Ok(())
}

pub(super) fn install(units: &Path, desired: [String; 5]) -> Result<(), Error> {
    let units = units.canonicalize()?;
    let config = Path::new(CONFIG);
    let files = [
        (units.as_path(), SUPERVISOR, 0o644),
        (units.as_path(), ATTEMPT, 0o644),
        (units.as_path(), VOLUME, 0o644),
        (config, PROFILE, 0o600),
        (Path::new(RULES), POLICY, 0o644),
    ];
    let lock = open_fence(config)?;
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o777 != 0o644 || meta.nlink() != 1 {
        return Err("invalid installation-owned Runner admission lock".into());
    }
    // A repeat of the same installation can succeed alongside a live slot.
    let recovery = config.join(RECOVERY);
    match lock.try_lock_shared() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(BUSY.into()),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    if !recovery.try_exists()? && unchanged(&snapshot(&files, &desired)?, &desired) && active()? {
        if !running_with_profile()? {
            return Err(LEGACY.into());
        }
        return Ok(());
    }
    lock.unlock()?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(BUSY.into()),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    // Also cover custody left behind after supervisor death. The legacy
    // supervisor never took the lock and must already be stopped.
    let mut was_active = replaceable()?;
    if let Some(bytes) = present(&recovery)? {
        let old: Revision = serde_json::from_slice(&bytes)?;
        if old.units != units {
            return Err(format!(
                "finish Runner recovery with --units {}",
                old.units.display()
            )
            .into());
        }
        require_empty_custody()?;
        restore(&files, &old)?;
        was_active = replaceable()?;
    }
    let previous = snapshot(&files, &desired)?;
    require_empty_custody()?;
    if unchanged(&previous, &desired) {
        if !was_active {
            start()?;
        }
        return Ok(());
    }
    provision_users()?;
    let old = Revision {
        units: units.clone(),
        was_active,
        contents: previous,
    };
    publish_install_file(config, RECOVERY, &serde_json::to_vec(&old)?, 0o600, false)?;
    let update = (|| -> Result<(), Error> {
        guard(config)?;
        if was_active {
            run(SYSTEMCTL, &["stop", SUPERVISOR])?;
        }
        for ((dir, name, mode), contents) in files.iter().zip(&desired) {
            let path = dir.join(name);
            publish_install_file(dir, name, contents.as_bytes(), *mode, path.try_exists()?)?;
        }
        run(SYSTEMCTL, &["daemon-reload"])?;
        for unit in [SUPERVISOR, ATTEMPT, VOLUME] {
            let loaded = property(unit, "FragmentPath")?;
            if Path::new(loaded.trim()).canonicalize()? != units.join(unit) {
                return Err(format!("systemd did not load {unit} from --units").into());
            }
        }
        remove(config, INSTALLING)?;
        start()?;
        run(SYSTEMCTL, &["enable", SUPERVISOR])?;
        remove(config, RECOVERY)?;
        Ok(())
    })();
    if let Err(error) = update {
        restore(&files, &old).map_err(|recovery| {
            format!("{error}; Runner installation recovery failed: {recovery}")
        })?;
        return Err(error);
    }
    Ok(())
}

#[test]
fn runner_profile_drain_fence_keeps_one_inode() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let installer = open_fence(dir).unwrap();
    let supervisor = open_fence(dir).unwrap();
    let inode = installer.metadata().unwrap().ino();
    supervisor.try_lock_shared().unwrap();
    assert!(matches!(
        installer.try_lock(),
        Err(TryLockError::WouldBlock)
    ));
    drop(supervisor);
    installer.try_lock().unwrap();
    publish_install_file(dir, PROFILE, b"other profile", 0o600, false).unwrap();
    let supervisor = open_fence(dir).unwrap();
    assert_eq!(supervisor.metadata().unwrap().ino(), inode);
    assert!(matches!(
        supervisor.try_lock_shared(),
        Err(TryLockError::WouldBlock)
    ));
    drop(installer);
    supervisor.try_lock_shared().unwrap();
}
