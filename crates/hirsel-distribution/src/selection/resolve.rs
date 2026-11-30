use super::{LocalCompiler, Request, Selector, Winner};
use crate::{
    Channel, Code, Digest, Failure, Result, Tag,
    statements::{ENVELOPE_LIMIT, Record, Trust},
};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup<'a> {
    Authorization,
    Tag(&'a Tag),
    Record(Digest),
    Pointer(&'a str),
}

/// Storage and transport supply uninterpreted bytes. None denotes a missing
/// object. The resolver bounds the stream and invokes the release verifier.
pub trait Catalog {
    fn open(&self, key: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>>;
}

pub(crate) fn read(catalog: &dyn Catalog, key: Lookup<'_>) -> Result<Option<Vec<u8>>> {
    let Some(stream) = catalog.open(key)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    stream
        .take(ENVELOPE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::filesystem("read toolchain statement", e))?;
    if bytes.len() > ENVELOPE_LIMIT {
        return Err(Failure::integrity("oversize release envelope"));
    }
    Ok(Some(bytes))
}

/// The manager stores these values in its private state. A replacement compares
/// the old checkpoint under the writer lock and commits only on equality.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Checkpoint {
    pub sequence: u64,
    pub expires: u64,
    pub envelope: Digest,
}

pub trait Decisions {
    fn tag_for_record(&self, record: Digest) -> Result<Option<Tag>>;
    fn checkpoint(&self, selector: &str) -> Result<Option<Checkpoint>>;
    fn advance(
        &self,
        selector: &str,
        previous: Option<Checkpoint>,
        new: Checkpoint,
        bytes: &[u8],
        release: &Release,
    ) -> Result<()>;
}

#[derive(Debug)]
pub enum Resolution {
    Local(LocalCompiler),
    Release(Release),
}

#[derive(Debug)]
pub struct Release {
    pub tag: Tag,
    pub commit: String,
    pub record: Digest,
    pub archive: Digest,
    pub size: u64,
    pub host: String,
    pub targets: Vec<String>,
    pub root: PathBuf,
    pub envelope: Vec<u8>,
    pub launcher_asset: Option<(String, Digest)>,
}

pub struct Resolver<'a> {
    pub home: &'a Path,
    pub host: &'a str,
    pub launcher: &'a Path,
    /// Set by the release that first ships inline pin support.
    pub first_inline_release: &'a Tag,
    pub cached: &'a dyn Catalog,
    pub remote: &'a dyn Catalog,
    pub trust: &'a Trust,
    pub decisions: &'a dyn Decisions,
    pub now: u64,
}

pub(crate) fn check_pin_floor(tag: &Tag, first: &Tag) -> Result<()> {
    if tag.cmp_precedence(first).is_lt() {
        return Err(Failure::new(
            Code::UnsupportedInlineToolchain,
            format!(
                "{} predates inline toolchain pins; select {} or later",
                tag.canonical(),
                first.canonical()
            ),
        ));
    }
    Ok(())
}

impl Resolver<'_> {
    pub fn resolve(
        &self,
        winner: &Winner,
        offline: bool,
        targets: &[String],
    ) -> Result<Resolution> {
        self.request(&winner.request, offline, targets)
            .map_err(|mut e| {
                e.detail = format!("{:?}: {}", winner.source, e.detail);
                e
            })
    }

    /// First installation and standalone upgrade use the same exact and pointer
    /// resolution as the launcher. A failed stable read cannot select latest.
    pub fn bootstrap(
        &self,
        channel: &Channel,
        offline: bool,
        targets: &[String],
    ) -> Result<Resolution> {
        channel
            .resolve(
                |tag| self.exact(tag, None, offline, targets, None),
                |name| {
                    let found = self.pointer(name, offline, targets)?;
                    if found.is_none() && self.decisions.checkpoint(name)?.is_some() {
                        return Err(self.missing(name, offline));
                    }
                    Ok(found)
                },
            )?
            .ok_or_else(|| self.missing(channel.name(), offline))
    }

    fn request(&self, request: &Request, offline: bool, targets: &[String]) -> Result<Resolution> {
        match request {
            Request::Local {
                path,
                expect_commit,
            } => {
                if !targets.is_empty() {
                    return Err(Failure::input(
                        "targets",
                        "target assertions require a qualified release",
                    ));
                }
                LocalCompiler::inspect(path, self.launcher, expect_commit.as_deref())
                    .map(Resolution::Local)
            }
            Request::Pinned(pin) => {
                check_pin_floor(&pin.release, self.first_inline_release)?;
                self.exact(
                    &pin.release,
                    Some(pin.record),
                    offline,
                    targets,
                    Some(&pin.request),
                )
            }
            Request::Record(d) => {
                let tag = self
                    .decisions
                    .tag_for_record(*d)?
                    .ok_or_else(|| self.missing(&format!("record:{d}"), true))?;
                self.exact(&tag, Some(*d), true, targets, None)
            }
            Request::Published(Selector::Exact(tag)) => {
                self.exact(tag, None, offline, targets, None)
            }
            Request::Published(selector) => {
                let name = selector.to_string();
                self.pointer(&name, offline, targets)?
                    .ok_or_else(|| self.missing(&name, offline))
            }
        }
    }

    fn pointer(&self, name: &str, offline: bool, targets: &[String]) -> Result<Option<Resolution>> {
        let previous = self.decisions.checkpoint(name)?;
        let cached = offline || previous.is_some_and(|p| self.now < p.expires);
        let source = if cached { self.cached } else { self.remote };
        let Some(bytes) = read(source, Lookup::Pointer(name))? else {
            return Ok(None);
        };
        // An exact replay of the committed envelope reopens that decision.
        // Any new envelope must advance the persisted per-selector sequence.
        let envelope = Digest::of(&bytes);
        let prior = previous.map_or(0, |p| {
            if cached && p.envelope == envelope {
                p.sequence.saturating_sub(1)
            } else {
                p.sequence
            }
        });
        let pointer = self.trust.pointer(&bytes, name, self.now, prior)?;
        let new = Checkpoint {
            sequence: pointer.sequence,
            expires: pointer.expires,
            envelope,
        };
        if cached && previous != Some(new) {
            return Err(Failure::integrity(
                "cached pointer differs from local checkpoint",
            ));
        }
        let record = self.bytes(&pointer.tag, Some(pointer.record_sha256), offline)?;
        let release = self.host_release(
            pointer.record(self.trust, &record)?,
            pointer.record_sha256,
            targets,
            record,
        )?;
        if previous != Some(new) {
            self.decisions
                .advance(name, previous, new, &bytes, &release)?;
        }
        Ok(Some(Resolution::Release(release)))
    }

    fn bytes(&self, tag: &Tag, digest: Option<Digest>, offline: bool) -> Result<Vec<u8>> {
        let key = digest.map_or(Lookup::Tag(tag), Lookup::Record);
        if let Some(bytes) = read(self.cached, key.clone())? {
            return Ok(bytes);
        }
        if !offline && let Some(bytes) = read(self.remote, key)? {
            return Ok(bytes);
        }
        Err(self.missing(&tag.canonical(), offline))
    }

    fn missing(&self, name: &str, offline: bool) -> Failure {
        let location = if offline {
            "verified local store"
        } else {
            "release catalog"
        };
        Failure::new(
            Code::ReleaseMissing,
            format!(
                "{name} is unavailable for {} in the {location}; use hirsel toolchain install {name}",
                self.host
            ),
        )
    }

    fn exact(
        &self,
        tag: &Tag,
        digest: Option<Digest>,
        offline: bool,
        targets: &[String],
        selector: Option<&Selector>,
    ) -> Result<Resolution> {
        let bytes = self.bytes(tag, digest, offline)?;
        let (record, digest) = self.trust.record(&bytes, tag, digest)?;
        if selector.is_some_and(|s| !s.matches(&record.tag, &record.commit)) {
            return Err(Failure::integrity(
                "release record differs from the pinned request",
            ));
        }
        self.host_release(record, digest, targets, bytes)
            .map(Resolution::Release)
    }

    fn host_release(
        &self,
        record: Record,
        digest: Digest,
        targets: &[String],
        envelope: Vec<u8>,
    ) -> Result<Release> {
        let tag = record.tag.canonical();
        let row = record
            .hosts
            .into_iter()
            .find(|h| h.host == self.host)
            .ok_or_else(|| {
                Failure::new(
                    Code::UnsupportedHost,
                    format!("host absent: {tag} has no archive for {}", self.host),
                )
            })?;
        for target in targets {
            if !row.targets.contains(target) {
                return Err(Failure::input(
                    "targets",
                    format!(
                        "{tag} on {} lacks {target}; available targets: {}",
                        self.host,
                        row.targets.join(", ")
                    ),
                ));
            }
        }
        let root = self
            .home
            .join("toolchains")
            .join(tag)
            .join(&row.host)
            .join(row.sha256.to_string());
        Ok(Release {
            tag: record.tag,
            commit: record.commit,
            record: digest,
            host: row.host,
            targets: row.targets,
            archive: row.sha256,
            size: row.size,
            root,
            envelope,
            launcher_asset: row
                .assets
                .into_iter()
                .find(|a| a.role == crate::statements::AssetRole::Launcher)
                .map(|a| (a.name, a.sha256)),
        })
    }
}
