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
    Tag(&'a Tag),
    Record(Digest),
    Pointer(&'a str),
}

/// Storage and transport supply uninterpreted bytes. None denotes a missing
/// object. The resolver bounds the stream and invokes the release verifier.
pub trait Catalog {
    fn open(&self, key: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>>;
}

fn read(catalog: &dyn Catalog, key: Lookup<'_>) -> Result<Option<Vec<u8>>> {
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub sequence: u64,
    pub envelope: Digest,
}

pub trait Decisions {
    fn tag_for_record(&self, record: Digest) -> Result<Option<Tag>>;
    fn checkpoint(&self, selector: &str) -> Result<Option<Checkpoint>>;
    fn advance(&self, selector: &str, previous: Option<Checkpoint>, new: Checkpoint) -> Result<()>;
}

#[derive(Debug)]
pub enum Resolution {
    Local(LocalCompiler),
    Release {
        tag: Tag,
        commit: String,
        record: Digest,
        archive: Digest,
        size: u64,
        host: String,
        root: PathBuf,
    },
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
                if pin
                    .release
                    .cmp_precedence(self.first_inline_release)
                    .is_lt()
                {
                    return Err(Failure::input(
                        "toolchain",
                        format!(
                            "{} predates inline toolchain pins; select {} or later",
                            pin.release.canonical(),
                            self.first_inline_release.canonical()
                        ),
                    ));
                }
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
        let source = if offline { self.cached } else { self.remote };
        let Some(bytes) = read(source, Lookup::Pointer(name))? else {
            return Ok(None);
        };
        // An exact replay of the committed envelope reopens that decision.
        // Any new envelope must advance the persisted per-selector sequence.
        let envelope = Digest::of(&bytes);
        let prior = previous.map_or(0, |p| {
            if offline && p.envelope == envelope {
                p.sequence.saturating_sub(1)
            } else {
                p.sequence
            }
        });
        let pointer = self.trust.pointer(&bytes, name, self.now, prior)?;
        let new = Checkpoint {
            sequence: pointer.sequence,
            envelope,
        };
        if offline && previous != Some(new) {
            return Err(Failure::integrity(
                "cached pointer differs from local checkpoint",
            ));
        }
        let record = self.bytes(&pointer.tag, Some(pointer.record_sha256), offline)?;
        let release = self.host_release(
            pointer.record(self.trust, &record)?,
            pointer.record_sha256,
            targets,
        )?;
        if previous != Some(new) {
            self.decisions.advance(name, previous, new)?;
        }
        Ok(Some(release))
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
        self.host_release(record, digest, targets)
    }

    fn host_release(
        &self,
        record: Record,
        digest: Digest,
        targets: &[String],
    ) -> Result<Resolution> {
        let tag = record.tag.canonical();
        let row = record
            .hosts
            .into_iter()
            .find(|h| h.host == self.host)
            .ok_or_else(|| {
                Failure::new(
                    Code::UnsupportedHost,
                    format!("{tag} has no host archive for {}", self.host),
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
        Ok(Resolution::Release {
            tag: record.tag,
            commit: record.commit,
            record: digest,
            host: row.host,
            archive: row.sha256,
            size: row.size,
            root,
        })
    }
}
