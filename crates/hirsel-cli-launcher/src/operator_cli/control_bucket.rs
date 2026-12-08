//! The pinned coordinates and StoreId of an external Fleet's control Store.
use super::{
    bucket::{Coordinates, bucket_access_key},
    fleet_settings::CONTROLLER_SETTINGS,
};
use crate::sealed_store::{FLEET_CONTROL, FLEET_WORKER, Vault};
use hirsel_core_net::{
    host_envelope::PrivateBytes,
    secret_rights::{self, ENTRY_CRED, SecretRight},
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io,
    path::Path,
    process::Command,
};

type Error = Box<dyn std::error::Error>;

pub(crate) fn configured() -> Result<Option<Coordinates>, Error> {
    let settings =
        CONTROLLER_SETTINGS.map(|(_, name, _)| env::var(name).ok().filter(|v| !v.is_empty()));
    if settings.iter().all(Option::is_none) {
        return Ok(None);
    }
    let missing = |index: usize| format!("Missing(\"{}\")", CONTROLLER_SETTINGS[index].0);
    let [endpoint, region, bucket, prefix] = settings;
    let endpoint = endpoint.ok_or_else(|| missing(0))?;
    let region = region.ok_or_else(|| missing(1))?;
    let bucket = bucket.ok_or_else(|| missing(2))?;
    let prefix = prefix.unwrap_or_default();
    let coordinates = Coordinates::fleet(&endpoint, &region, &bucket, &prefix)?;
    if super::aws_endpoint::endpoint_class(&coordinates.endpoint, &coordinates.region)
        == super::aws_endpoint::EndpointClass::Refused
    {
        return Err("unsupported AWS S3 endpoint for the configured Fleet region".into());
    }
    Ok(Some(coordinates))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bootstrap {
    pub(super) fleet: Coordinates,
    control_prefix: String,
    store: Option<[u64; 2]>,
}

impl Bootstrap {
    pub(crate) fn read(state: &Path) -> Result<Option<Self>, Error> {
        let path = state.join("store");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                let found: Self = serde_json::from_reader(File::open(path)?)?;
                found.fleet.validate()?;
                let prefix = format!("{}control/", found.fleet.prefix);
                let id = found
                    .control_prefix
                    .strip_prefix(&prefix)
                    .and_then(|id| id.strip_suffix('/'));
                if !id.is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err("invalid control Store prefix".into());
                }
                Ok(Some(found))
            }
            Ok(_) => Err("unsupported control Store at STATE/store".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn start(state: &Path, founder: bool) -> Result<Self, Error> {
        let configured = configured()?;
        if let Some(found) = Self::read(state)? {
            if configured.is_some_and(|coords| coords != found.fleet) {
                return Err("the Fleet bucket coordinates are pinned at founding".into());
            }
            if found.store.is_none() && !founder {
                return Err("the founder has not opened the control Store".into());
            }
            return Ok(found);
        }
        if !founder {
            return Err("a standby needs the founder's STATE/store descriptor".into());
        }
        let fleet = configured.ok_or("founding an external Fleet requires fleet.bucket.endpoint, fleet.bucket.aws_region and fleet.bucket.name")?;
        let mut attempt = [0; 16];
        SystemRandom::new()
            .fill(&mut attempt)
            .map_err(|_| "control Store prefix unavailable")?;
        let control_prefix = format!(
            "{}control/{}/",
            fleet.prefix,
            hirsel_core_ids::hex::encode(&attempt)
        );
        let bootstrap = Self {
            fleet,
            control_prefix,
            store: None,
        };
        bootstrap.save(state)?;
        Ok(bootstrap)
    }

    fn save(&self, state: &Path) -> Result<(), Error> {
        let mut temp = tempfile::NamedTempFile::new_in(state)?;
        serde_json::to_writer(&mut temp, self)?;
        hirsel_durable_publish::durable_publish(temp.path(), &state.join("store"))?;
        Ok(())
    }

    pub(crate) fn pin_store(&mut self, state: &Path, id: [u64; 2]) -> Result<(), Error> {
        if let Some(saved) = self.store {
            if saved != id {
                return Err("controller opened a different StoreId".into());
            }
            return Ok(());
        }
        self.store = Some(id);
        if let Err(error) = self.save(state) {
            self.store = None;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn configure(
        &self,
        cmd: &mut Command,
        state: &Path,
        founder: bool,
    ) -> Result<([String; 4], PrivateBytes, SecretRight), Error> {
        let fleet = self.fleet.arguments();
        cmd.arg(if founder { "1" } else { "0" })
            .arg(&self.control_prefix);
        if let Some([hi, lo]) = self.store {
            cmd.args([hi.to_string(), lo.to_string()]);
        } else {
            cmd.args(["", ""]);
        }
        let vault = Vault::at(state);
        let worker = vault.resolve(FLEET_WORKER)?;
        let writer = vault.resolve(FLEET_CONTROL)?;
        scoped(&worker, &writer)?;
        Ok((
            fleet,
            worker,
            SecretRight {
                label: secret_rights::label(ENTRY_CRED, 0),
                policy: "kdf".into(),
                material: writer,
            },
        ))
    }
}

fn scoped(worker: &[u8], writer: &[u8]) -> io::Result<()> {
    if bucket_access_key(worker)? == bucket_access_key(writer)? {
        return Err(io::Error::other(
            "give fleet_control_write its own restricted control-prefix credential",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn credential(access: &str) -> Vec<u8> {
        format!(
            r#"{{"AccessKeyId":"{access}","SecretAccessKey":"s","Token":"","Expiration":"never"}}"#
        )
        .into_bytes()
    }

    #[test]
    fn founder_pins_the_control_store_before_standbys_can_open_it() {
        let state = tempfile::tempdir().unwrap();
        let state = state.path();
        let fleet =
            super::Coordinates::fleet("https://s3.example", "auto", "places", "fleet").unwrap();
        let mut bootstrap = super::Bootstrap {
            fleet,
            control_prefix: "fleet/control/0123456789abcdef0123456789abcdef/".into(),
            store: None,
        };
        bootstrap.save(state).unwrap();
        assert!(super::Bootstrap::start(state, false).is_err());
        bootstrap.pin_store(state, [17, 29]).unwrap();
        let mut standby = super::Bootstrap::start(state, false).unwrap();
        assert_eq!(standby.store, Some([17, 29]));
        assert!(standby.pin_store(state, [17, 30]).is_err());
        assert_eq!(
            super::Bootstrap::start(state, true).unwrap().store,
            Some([17, 29])
        );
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
