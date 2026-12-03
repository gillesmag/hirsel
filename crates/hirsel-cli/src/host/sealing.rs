//! A host key lives outside the backed-up sealed store. Linux adds systemd's TPM2
//! credential when the machine exposes a TPM2. The inner AEAD binds the seal mode.
use crate::sealed_store::{PrivateBytes, refused};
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

fn directory(create: bool, config: Option<&Path>) -> io::Result<PathBuf> {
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
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != crate::operator::operator_uid() {
        return Err(refused());
    }
    Ok(dir)
}

fn host_key(create: bool, config: Option<&Path>) -> io::Result<PrivateBytes> {
    let dir = directory(create, config).map_err(|_| refused())?;
    let path = dir.join("host.key");
    if create && !path.try_exists()? {
        let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
        staged.write_all(&fresh()[..])?;
        staged.as_file().sync_all()?;
        match staged.persist_noclobber(&path) {
            Ok(_) => File::open(&dir)?.sync_all()?,
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err.error),
        }
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| refused())?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.mode() & 0o077 != 0
        || meta.uid() != crate::operator::operator_uid()
        || meta.len() != 32
    {
        return Err(refused());
    }
    let mut key = PrivateBytes::new(vec![0; 32]);
    file.read_exact(&mut key)?;
    Ok(key)
}

fn tpm(input: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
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
