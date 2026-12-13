use super::{Error, Schema, Url};
pub(super) use hirsel_sdk::EntryKind as Kind;
use hirsel_sdk::{Disclosure, ExportKey, Recovery, Retention, SlotKind, check_export_keys};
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
    #[serde(flatten)]
    pub key: ExportKey,
    pub kind: Kind,
    pub identity: Vec<u8>,
    pub args: Schema,
    pub result: Schema,
    pub args_fp: String,
    pub result_fp: String,
    pub recovery: Option<Recovery>,
    pub slots: Vec<Slot>,
    pub retention: Option<Retention>,
    pub room: Option<Room>,
    pub event: Option<Event>,
}

impl Entry {
    pub fn path(&self) -> String {
        self.key.to_string()
    }
}

#[derive(Deserialize)]
pub(super) struct Slot {
    pub name: String,
    pub kind: SlotKind,
    pub disclosure: Disclosure,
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
        check_export_keys(
            catalog
                .entries
                .iter()
                .map(|entry| (&entry.key, entry.identity.as_slice())),
        )?;
        for entry in &catalog.entries {
            if entry.key != ExportKey::from_identity(&entry.identity)? {
                return Err(format!(
                    "Malformed: manifest key {} does not match its entry identity",
                    entry.key
                )
                .into());
            }
        }
        Ok(catalog)
    }

    pub fn select(&self, name: &str) -> Result<&Entry, Error> {
        let key: ExportKey = name.parse()?;
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .ok_or_else(|| format!("the Place has no entry `{name}`; use --list").into())
    }

    pub fn fetch(url: &Url, timeout: Duration) -> Result<Self, Error> {
        let agent = hirsel_http::place_catalog_agent(timeout, url.secure())?;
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
