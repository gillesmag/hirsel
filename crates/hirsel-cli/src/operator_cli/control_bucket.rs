//! The controller starts from STATE/store. An atomic exchange replaces its
//! Directory with the verified Bucket descriptor while its local writer is held.
use super::{bucket::Coordinates, installed};
use crate::sealed_store::{FLEET_CONTROL, FLEET_WORKER, Vault};
use hirsel_core_net::secret_rights::{self, ENTRY_CRED, SecretRight};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};

type Error = Box<dyn std::error::Error>;
pub(super) const CONTROL_CREDENTIAL: &str = FLEET_CONTROL;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bootstrap {
    coordinates: Coordinates,
    store: [u64; 2],
}

impl Bootstrap {
    pub(crate) fn read(state: &Path) -> Result<Option<Self>, Error> {
        let path = state.join("store");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => Ok(None),
            Ok(meta) if meta.is_file() => {
                let found: Self = serde_json::from_reader(File::open(path)?)?;
                found.coordinates.validate()?;
                Ok(Some(found))
            }
            Ok(_) => Err("invalid control Store bootstrap".into()),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && !state.join("retired-control").try_exists()? =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Appends the control Store bootstrap to `cmd`'s arguments: the control prefix's
    /// endpoint, region, bucket and prefix, and the expected StoreId's high and low words.
    /// The writer credential is the returned right, never an argument.
    pub(crate) fn configure(&self, cmd: &mut Command, state: &Path) -> Result<SecretRight, Error> {
        cmd.args(self.coordinates.arguments())
            .arg(self.store[0].to_string())
            .arg(self.store[1].to_string());
        Ok(SecretRight {
            label: secret_rights::label(ENTRY_CRED, 0),
            policy: "kdf".into(),
            material: Vault::at(state).resolve(CONTROL_CREDENTIAL)?,
        })
    }
}

pub(super) fn requested(state: &Path) -> Result<bool, Error> {
    Ok(state
        .join("sealed/values")
        .join(CONTROL_CREDENTIAL)
        .try_exists()?
        && Bootstrap::read(state)?.is_none())
}

#[derive(Deserialize)]
struct Identity<'a> {
    #[serde(rename = "AccessKeyId")]
    access: &'a str,
}

// The control writer must not be the Place writer: a shared key would let every
// worker write the control prefix (fleet.md "Bare-Box").
fn scoped(worker: &[u8], writer: &[u8]) -> Result<(), Error> {
    if serde_json::from_slice::<Identity>(worker)?.access
        == serde_json::from_slice::<Identity>(writer)?.access
    {
        return Err("give fleet_control_write its own restricted control-prefix credential".into());
    }
    Ok(())
}

pub(super) fn publish(state: &Path, root: &Coordinates) -> Result<(), Error> {
    let _launcher = crate::launcher::lock(state)?;
    let _bootstrap = crate::launcher::found::controller_lock(state)?;
    if !requested(state)? {
        return Ok(());
    }
    let dir = File::open(state)?;
    crate::launcher::private_dir(state.join("control-work"))?;
    let mut coordinates = root.clone();
    let mut attempt = [0; 16];
    use ring::rand::{SecureRandom, SystemRandom};
    SystemRandom::new()
        .fill(&mut attempt)
        .map_err(|_| "control publication ID unavailable")?;
    coordinates.prefix = format!(
        "{}control/{}/",
        root.prefix,
        hirsel_core_ids::hex::encode(&attempt)
    );
    let mut bootstrap = Bootstrap {
        coordinates,
        store: [0; 2],
    };
    let program = installed("fleet_control_publish")?;
    let mut cmd = crate::child_env::command(&program, crate::child_env::Kind::Helper);
    cmd.current_dir(state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    hirsel_launch::services(&program)?.direct(&mut cmd)?;
    let writer = bootstrap.configure(&mut cmd, state)?;
    cmd.arg(&root.prefix)
        .arg(crate::operator_cli::fleet_bucket::recover_days()?.to_string());
    scoped(&Vault::at(state).resolve(FLEET_WORKER)?, &writer.material)?;
    let bytes = secret_rights::encode(&[writer])?;
    let (reader, mut write) = io::pipe()?;
    let read = crate::launcher::above_launch_slots(reader.as_raw_fd())?;
    drop(reader);
    let slot = hirsel_core_ids::launch::FIRST_INHERITED_FD;
    cmd.env(
        secret_rights::SECRET_RIGHTS_ENV,
        secret_rights::designation(std::process::id() as i32, slot),
    );
    // The child receives only the read end of this one credential pipe.
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(read.as_raw_fd(), slot) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    drop(cmd);
    let response = (|| -> Result<(), Error> {
        write.write_all(&bytes)?;
        drop(write);
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
        let (hi, lo) = line
            .trim_end()
            .split_once(' ')
            .ok_or("controller backup was not verified")?;
        bootstrap.store = [hi.parse()?, lo.parse()?];
        let mut tmp = tempfile::NamedTempFile::new_in(state)?;
        serde_json::to_writer(&mut tmp, &bootstrap)?;
        let (_, staged) = tmp.into_parts();
        hirsel_host_tools::durable_publish(&staged, &state.join("retired-control"))?;
        staged.keep()?;
        crate::host::exchange_control_store(&dir)?;
        Ok(())
    })();
    drop(child.stdin.take());
    let finished = child.wait()?;
    response?;
    if !finished.success() {
        return Err("failed to release the retired control writer".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn credential(access: &str) -> Vec<u8> {
        format!(r#"{{"AccessKeyId":"{access}","SecretAccessKey":"s","Token":"","Expiration":""}}"#)
            .into_bytes()
    }

    #[test]
    fn control_writer_refuses_the_place_writer_key() {
        let shared = super::scoped(&credential("AKIAPLACE"), &credential("AKIAPLACE"));
        assert!(
            shared.is_err_and(|e| e.to_string().contains("its own restricted")),
            "a control writer sharing the Place writer's key was accepted"
        );
        super::scoped(&credential("AKIAPLACE"), &credential("AKIACONTROL")).unwrap();
    }
}
