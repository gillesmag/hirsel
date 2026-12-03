use super::{Error, Schema, Url};
pub(super) use hirsel_sdk::EntryKind as Kind;
use hirsel_sdk::Recovery;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
pub(super) struct Catalog {
    version: u32,
    pub launch: Launch,
    pub entries: Vec<Entry>,
}

#[derive(Deserialize)]
pub(super) struct Launch {
    pub digest: Vec<u8>,
    pub target: String,
    pub n_place: String,
}

#[derive(Deserialize)]
pub(super) struct Entry {
    module: Vec<String>,
    name: String,
    pub kind: Kind,
    pub identity: Vec<u8>,
    pub args: Schema,
    pub result: Schema,
    pub args_fp: String,
    pub result_fp: String,
    pub recovery: Option<Recovery>,
    pub slots: Vec<Slot>,
    pub room: Option<Room>,
    pub event: Option<Event>,
}

impl Entry {
    pub fn path(&self) -> String {
        format!("{}/{}", self.module.join("."), self.name)
    }
}

#[derive(Deserialize)]
pub(super) struct Slot {
    pub name: String,
    pub key: Schema,
    pub value: Schema,
}

#[derive(Deserialize)]
pub(super) struct Room {
    pub state: Schema,
    pub message: Schema,
}

#[derive(Deserialize)]
pub(super) struct Event {
    pub payload: Schema,
}

impl Catalog {
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let catalog: Self = serde_json::from_slice(bytes)?;
        if catalog.version != 2 {
            return Err(format!("unsupported Place manifest version {}", catalog.version).into());
        }
        Ok(catalog)
    }

    pub fn fetch(url: &Url, timeout: Duration) -> Result<Self, Error> {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .proxy(None);
        let agent = if url.secure() {
            hirsel_http::owned::agent(config.build(), hirsel_tls::OwnedKex::provisioned()?)?
        } else {
            config.build().into()
        };
        let endpoint = url.manifest();
        let mut reply = agent
            .get(&endpoint)
            .call()
            .map_err(|err| format!("fetch Place manifest at {endpoint}: {err}"))?;
        let bytes = reply
            .body_mut()
            .with_config()
            .limit(super::MESSAGE_LIMIT as u64)
            .read_to_vec()?;
        Self::read(&bytes)
    }
}
