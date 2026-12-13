mod auth;
mod hash;
pub mod local;
mod pack;
pub(crate) mod packer;
mod pkt;
mod snapshot;
mod transport;

pub use hash::Oid;
pub use packer::pack_listed;
pub use transport::{Listed, Remote, list_refs};

use crate::package_manifest::GitSource;
use crate::package_sources::PackageSources;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub enum Failure {
    Fetch(String),
    Pack(String),
    Refusal(String),
}

impl Failure {
    pub fn explain(self, id: &impl std::fmt::Display, source: &str) -> String {
        self.explain_after(&format!("{id}: "), source)
    }

    pub fn explain_after(self, who: &str, source: &str) -> String {
        match self {
            Self::Fetch(cause) => format!("{who}fetching {source} failed: {cause}"),
            Self::Pack(failure) => format!("{who}{source} sent a bad pack: {failure}"),
            Self::Refusal(text) => text,
        }
    }
}

pub const FETCH_LIMIT: u32 = 256;
pub const RECEIVED_LIMIT: u64 = 1 << 30;

pub struct Budget {
    pub outer: String,
    fetches: u32,
    received: u64,
}

impl Budget {
    pub fn new(outer: String) -> Self {
        Self {
            outer,
            fetches: 0,
            received: 0,
        }
    }

    pub fn fetch(&mut self) -> Result<(), Failure> {
        self.fetches += 1;
        if self.fetches > FETCH_LIMIT {
            return Err(Failure::Refusal(format!(
                "{} causes more than {FETCH_LIMIT} fetches",
                self.outer
            )));
        }
        Ok(())
    }

    pub fn receive(&mut self, bytes: usize) -> Result<(), Failure> {
        self.received += bytes as u64;
        if self.received > RECEIVED_LIMIT {
            return Err(Failure::Fetch("over the limit of 1 GiB received".into()));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct CommitObjects {
    objects: Arc<dyn pack::Objects>,
    // Only this invocation keeps the credential, to detect echoes in snapshot diagnostics.
    auth: Option<Arc<auth::Authorization>>,
}

#[derive(Clone, Default)]
pub struct Session {
    packs: Arc<Mutex<HashMap<(String, String), CommitObjects>>>,
}

impl Session {
    fn get(&self, source: &GitSource) -> Option<CommitObjects> {
        let packs = self.packs.lock().unwrap();
        packs
            .get(&(source.url.clone(), source.rev.clone()))
            .cloned()
    }

    fn put(&self, source: &GitSource, pack: CommitObjects) {
        let mut packs = self.packs.lock().unwrap();
        packs.insert((source.url.clone(), source.rev.clone()), pack);
    }
}

pub fn quote_text(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(&text[..text.len().min(256)]);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0}'..='\u{1f}' | '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", u32::from(ch)));
            }
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Clone, Copy)]
pub(crate) enum AcquisitionOrigin {
    Workspace,
    LocalSnapshot,
    DownloadedSnapshot,
}

impl AcquisitionOrigin {
    fn nested(self, parent: &GitSource) -> Self {
        if parent.local().is_none() || matches!(self, Self::DownloadedSnapshot) {
            Self::DownloadedSnapshot
        } else {
            Self::LocalSnapshot
        }
    }
}

fn commit_pack(
    store: &PackageSources,
    budget: &mut Budget,
    git: &GitSource,
    remote: Option<&Remote>,
    origin: AcquisitionOrigin,
) -> Result<CommitObjects, Failure> {
    if let Some(pack) = store.session.get(git) {
        return Ok(pack);
    }
    let pack = if let Some(top) = git.local() {
        let id = Oid::parse(&git.rev).expect("rev is a commit id");
        let format = hash::Format::of_rev(&git.rev).expect("rev is a commit id");
        let local = local::Local::open(top, format)?;
        local.require(&id)?;
        CommitObjects {
            objects: Arc::new(local),
            auth: None,
        }
    } else {
        budget.fetch()?;
        let connected;
        let remote = match remote {
            Some(remote)
                if remote.requested(&git.url) && matches!(origin, AcquisitionOrigin::Workspace) =>
            {
                remote
            }
            Some(_) => {
                return Err(Failure::Fetch(
                    "Git reference listing does not authorize this request".into(),
                ));
            }
            None => {
                connected = transport::connect(store, &git.url, budget, origin)?;
                &connected
            }
        };
        CommitObjects {
            objects: Arc::new(transport::fetch(remote, &git.rev, budget)?),
            auth: remote.authorization().cloned(),
        }
    };
    store.session.put(git, pack.clone());
    Ok(pack)
}
