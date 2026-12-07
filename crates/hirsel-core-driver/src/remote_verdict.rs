//! A determined native pass under its planned execution key. The pack seal
//! supplies the tester identity. The payload retains the executed build's
//! builder and checker dependencies in their original roles.
use super::{Basis, Kind, Remote, trusts};
use crate::store::{Bare, Store, kind};
use hirsel_core_ids::ContentHash;
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Blob {
    pub hash: ContentHash,
    pub len: u64,
}

impl Blob {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            hash: Bare::of(bytes).address,
            len: bytes.len() as u64,
        }
    }

    pub fn load(self, store: &Store) -> io::Result<Option<Vec<u8>>> {
        Ok(store
            .entry(kind::BLOB, self.hash)?
            .filter(|bytes| bytes.len() as u64 == self.len && Bare::of(bytes).address == self.hash)
            .map(|bytes| bytes.to_vec()))
    }

    pub fn save(bytes: &[u8], store: &Store) -> io::Result<Self> {
        let bare = store.put_blob(bytes)?;
        Ok(Self {
            hash: bare.address,
            len: bytes.len() as u64,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Evidence {
    pub stdout: Blob,
    pub stderr: Blob,
    pub laws: Blob,
    pub coverage: Blob,
}

impl Evidence {
    pub(super) fn names(self) -> Vec<ContentHash> {
        vec![
            self.stdout.hash,
            self.stderr.hash,
            self.laws.hash,
            self.coverage.hash,
        ]
    }
}

/// What the recorded execution cost, served on a hit in place of the
/// hit's own (near-zero) time. Never on stdout.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Metrics {
    pub original_wall_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    schema: u32,
    pub key: ContentHash,
    pub basis: Basis,
    pub metrics: Metrics,
    pub evidence: Evidence,
}

const SCHEMA: u32 = 2;

impl Record {
    pub fn new(key: ContentHash, basis: Basis, metrics: Metrics, evidence: Evidence) -> Self {
        Self {
            schema: SCHEMA,
            key,
            basis,
            metrics,
            evidence,
        }
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        crate::decode::<Self>(bytes).filter(|record| record.schema == SCHEMA)
    }
}

pub(super) fn origin(tester: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.depot-tester-origin.v1", [tester.0.as_slice()])
}

impl Remote {
    pub fn verdicts(
        &self,
        store: &Store,
        key: ContentHash,
        fetch: bool,
    ) -> io::Result<Vec<(ContentHash, Record)>> {
        let mut records = Vec::new();
        for tester in &self.testers {
            let origin = store.clone().origin(origin(tester.id));
            let mut payload = origin.get_current_bounded(key, self.policy.record_bytes)?;
            if fetch
                && payload
                    .as_deref()
                    .and_then(Record::parse)
                    .is_none_or(|record| {
                        record
                            .evidence
                            .names()
                            .into_iter()
                            .any(|name| !store.has_blob(name).unwrap_or(false))
                    })
            {
                payload = self
                    .depot()?
                    .record(self, store, Kind::TestVerdict, tester, key)?;
                if payload.is_some() {
                    store.commit()?;
                }
            }
            if let Some(record) = payload.as_deref().and_then(Record::parse)
                && record.key == key
                && trusts(Some(self), &record.basis)
            {
                records.push((tester.id, record));
            }
        }
        Ok(records)
    }

    pub fn offer_verdict(&self, store: &Store, key: ContentHash) {
        self.offer(Kind::TestVerdict, store, key);
    }
}
