//! A host key lives outside the backed-up sealed store. Linux adds systemd's TPM2
//! credential when the machine exposes a TPM2. The inner AEAD binds the seal mode.
use crate::sealed_store::{PrivateBytes, is_refused, refused, refused_detail};
use hirsel_core_net::{host_envelope::fresh, key_wrap};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum Mode {
    Host,
    HostTpm2,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::HostTpm2 => "host+tpm2",
        }
    }
    fn detect() -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::path::Path;
            let sys = Path::new("/sys/class/tpm");
            if sys.try_exists()? {
                for entry in fs::read_dir(sys)? {
                    let path = entry?.path().join("tpm_version_major");
                    if fs::read_to_string(path)?.trim() == "2" {
                        return Ok(Self::HostTpm2);
                    }
                }
            }
            if Path::new("/dev/tpmrm0").try_exists()?
                || Path::new("/sys/firmware/acpi/tables/TPM2").try_exists()?
            {
                return Ok(Self::HostTpm2);
            }
        }
        Ok(Self::Host)
    }
}

fn uid_mismatch_refusal(
    current_uid: u32,
    owner_uid: u32,
    config_dir: Option<&Path>,
    path: &Path,
) -> io::Error {
    match crate::operator::service_user_hint(current_uid, owner_uid, config_dir) {
        Some(hint) => refused_detail(format!("sealing path {} is {hint}", path.display())),
        None => refused(),
    }
}

fn directory_for_uid(create: bool, config: Option<&Path>, uid: u32) -> io::Result<PathBuf> {
    let base = config
        .map(Path::to_owned)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .filter(|p| p.is_absolute())
        .ok_or_else(refused)?;
    let dir = base.join("hirsel-sealing");
    if create && !dir.try_exists()? {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)?;
        File::open(&base)?.sync_all()?;
    }
    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(err)
            if err.kind() == io::ErrorKind::NotFound && !create && uid == 0 && config.is_none() =>
        {
            let installed_cfg = Path::new(crate::launcher::up::KEY_CONFIG);
            let installed_dir = installed_cfg.join("hirsel-sealing");
            if let Ok(installed_meta) = fs::symlink_metadata(&installed_dir)
                && installed_meta.uid() != uid
            {
                return Err(uid_mismatch_refusal(
                    uid,
                    installed_meta.uid(),
                    Some(installed_cfg),
                    &installed_dir,
                ));
            }
            return Err(err);
        }
        Err(err) => return Err(err),
    };
    if meta.uid() != uid {
        return Err(uid_mismatch_refusal(uid, meta.uid(), Some(&base), &dir));
    }
    if !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err(refused());
    }
    Ok(dir)
}

fn host_key(create: bool, config: Option<&Path>) -> io::Result<PrivateBytes> {
    host_key_for_uid(create, config, crate::operator::operator_uid())
}

fn host_key_for_uid(create: bool, config: Option<&Path>, uid: u32) -> io::Result<PrivateBytes> {
    let dir = directory_for_uid(create, config, uid)
        .map_err(|err| if is_refused(&err) { err } else { refused() })?;
    let path = dir.join("host.key");
    if create && !path.try_exists()? {
        let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
        staged.write_all(&fresh()[..])?;
        let (_, staged) = staged.into_parts();
        match hirsel_host_tools::durable_publish_new(&staged, &path) {
            Ok(()) => drop(staged.keep()?),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err),
        }
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(|_| refused())?;
    let meta = file.metadata()?;
    if meta.uid() != uid {
        return Err(uid_mismatch_refusal(uid, meta.uid(), dir.parent(), &path));
    }
    if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() != 32 {
        return Err(refused());
    }
    let mut key = PrivateBytes::new(vec![0; 32]);
    file.read_exact(&mut key)?;
    Ok(key)
}

fn tpm(input: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let mut cmd = Command::new("/usr/bin/systemd-creds");
    cmd.arg("--name=hirsel-host-sealing-root");
    if encrypt {
        cmd.args(["--with-key=tpm2", "encrypt"]);
    } else {
        cmd.arg("decrypt");
    }
    let mut child = cmd
        .args(["-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| refused())?;
    let sent = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(refused());
    }
    sent?;
    Ok(output.stdout)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Credential {
    mode: Mode,
    blob: Vec<u8>,
}
impl Credential {
    pub(super) fn mode(&self) -> &'static str {
        self.mode.name()
    }
    pub(super) fn seal(root: &[u8], config: Option<&Path>) -> io::Result<Self> {
        let mode = Mode::detect()?;
        let policy = format!("hirsel host sealing root v1 {}", mode.name());
        let wrapped = key_wrap::wrap_with_salt(
            &host_key(true, config)?,
            &policy,
            root,
            true,
            key_wrap::salt(),
        )
        .map_err(|_| refused())?;
        let blob = match mode {
            Mode::Host => wrapped,
            Mode::HostTpm2 => tpm(&wrapped, true)?,
        };
        Ok(Self { mode, blob })
    }
    pub(super) fn open(&self, config: Option<&Path>) -> io::Result<PrivateBytes> {
        let unsealed;
        let wrapped = match self.mode {
            Mode::Host => self.blob.as_slice(),
            Mode::HostTpm2 => {
                unsealed = tpm(&self.blob, false)?;
                &unsealed
            }
        };
        let mut root = PrivateBytes::default();
        let policy = key_wrap::unwrap_into(&host_key(false, config)?, wrapped, &mut root)
            .map_err(|_| refused())?;
        if policy != format!("hirsel host sealing root v1 {}", self.mode()) || root.len() != 32 {
            return Err(refused());
        }
        Ok(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn host_key_uid_mismatch_refuses_with_host_seal_refused_and_sudo_hint() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("creds");
        let sealing_dir = config.join("hirsel-sealing");
        fs::create_dir_all(&sealing_dir).unwrap();
        fs::set_permissions(&sealing_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let key_path = sealing_dir.join("host.key");
        fs::write(&key_path, [0x42u8; 32]).unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();

        let owner_uid = fs::symlink_metadata(&sealing_dir).unwrap().uid();
        let simulated_caller_uid = if owner_uid == 0 { 1000 } else { 0 };
        let err = host_key_for_uid(false, Some(&config), simulated_caller_uid).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(is_refused(&err));
        let msg = err.to_string();
        assert!(msg.contains("HostSealRefused"), "{msg}");
        assert!(msg.contains("sudo -u "), "{msg}");
        assert!(
            msg.contains(&format!("XDG_CONFIG_HOME={}", config.display())),
            "{msg}"
        );
        assert!(msg.contains(&format!("uid {owner_uid}")), "{msg}");
        assert!(
            msg.contains(&format!("current uid is {simulated_caller_uid}")),
            "{msg}"
        );
    }
}
