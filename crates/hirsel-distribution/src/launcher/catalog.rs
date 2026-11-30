use crate::{
    Code, Digest, Failure, Locked, ReleaseSource, Result, Tag, fsx,
    host::HOST,
    selection::{Catalog, Checkpoint, Decisions, Lookup, Resolution, Resolver, Winner},
    statements::{ENVELOPE_LIMIT, Trust},
};
use rustix::fd::OwnedFd;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FIRST_INLINE_RELEASE: &str = include_str!("../../../../docs/spec/inline-toolchain-floor");
pub(super) const ROOT: &[u8; 32] =
    include_bytes!("../../../../tools/toolchain-dist/release-trust/root.pub");
pub(super) const KEYS: &[u8] =
    include_bytes!("../../../../tools/toolchain-dist/release-trust/keys.json");

#[derive(Deserialize, Serialize)]
struct Pointer {
    checkpoint: Checkpoint,
    envelope: String,
}

struct Store<'a> {
    state: Option<&'a OwnedFd>,
    home: &'a Path,
    read_only: bool,
}

impl Store<'_> {
    fn read<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.state
            .map(|dir| fsx::read_record(dir, key))
            .transpose()
            .map(Option::flatten)
    }
}

impl Catalog for Store<'_> {
    fn open(&self, lookup: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>> {
        let digest = match lookup {
            Lookup::Authorization => {
                return Err(Failure::integrity(
                    "authorization requires its durable checkpoint",
                ));
            }
            Lookup::Tag(tag) => match self.read(&tag_key(tag))? {
                Some(digest) => digest,
                None => return Ok(None),
            },
            Lookup::Record(digest) => digest,
            Lookup::Pointer(name) => {
                let p: Option<Pointer> = self.read(&pointer_key(name))?;
                return Ok(p.map(|p| Box::new(std::io::Cursor::new(p.envelope)) as Box<dyn Read>));
            }
        };
        let Some(dir) = self.state else {
            return Ok(None);
        };
        Ok(fsx::open_owned_file(dir, &format!("record-{digest}.json"))?
            .map(|f| Box::new(f) as Box<dyn Read>))
    }
}

fn tag_key(tag: &Tag) -> String {
    format!("tag-{}.json", Digest::of(tag.canonical().as_bytes()))
}
fn pointer_key(name: &str) -> String {
    format!("pointer-{}.json", Digest::of(name.as_bytes()))
}

impl Decisions for Store<'_> {
    fn tag_for_record(&self, digest: Digest) -> Result<Option<Tag>> {
        self.read(&format!("record-{digest}.tag"))
    }
    fn checkpoint(&self, name: &str) -> Result<Option<Checkpoint>> {
        Ok(self
            .read::<Pointer>(&pointer_key(name))?
            .map(|p| p.checkpoint))
    }
    fn advance(
        &self,
        name: &str,
        previous: Option<Checkpoint>,
        new: Checkpoint,
        bytes: &[u8],
        release: &crate::selection::Release,
    ) -> Result<()> {
        if self.read_only {
            return Ok(());
        }
        let locked = super::lock(self.home, true)?.expect("created prefix");
        let key = pointer_key(name);
        let existing = fsx::read_record::<Pointer>(locked.state(), &key)?.map(|p| p.checkpoint);
        if existing == Some(new) {
            return Ok(());
        }
        if existing != previous {
            return Err(Failure::new(
                Code::Busy,
                "release pointer changed during resolution",
            ));
        }
        remember(&locked, &release.tag, release.record, &release.envelope)?;
        fsx::write_record(
            locked.state(),
            &key,
            &Pointer {
                checkpoint: new,
                envelope: std::str::from_utf8(bytes)
                    .map_err(|_| Failure::integrity("invalid release pointer encoding"))?
                    .into(),
            },
        )
    }
}

impl Catalog for ReleaseSource {
    fn open(&self, key: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>> {
        if let Lookup::Pointer(name @ ("pre" | "stable" | "latest")) = key {
            let (body, length) = self.get(
                "https://hirsel.ai/releases/v2/channels.json",
                "release channels",
            )?;
            let bytes = crate::transport::metadata(
                body,
                length,
                3 * ENVELOPE_LIMIT as u64 + 1024,
                "release channels",
            )?;
            return Ok(crate::statements::channel_envelope(&bytes, name)?
                .map(|b| Box::new(std::io::Cursor::new(b)) as Box<dyn Read>));
        }
        let path = match key {
            Lookup::Authorization => "keys".into(),
            Lookup::Record(d) => format!("records/{d}"),
            Lookup::Tag(t) => format!("tags/{}", t.canonical().replace('+', "%2B")),
            Lookup::Pointer(name @ ("canary" | "nightly")) => format!("rolling/{name}"),
            Lookup::Pointer(name) => {
                if let Some(commit) = name.strip_prefix("commit:") {
                    format!("commits/{commit}")
                } else {
                    format!("series/{name}")
                }
            }
        };
        match self.get(&format!("https://hirsel.ai/releases/v2/{path}.json"), &path) {
            Ok((body, len)) => Ok(Some(Box::new(std::io::Cursor::new(
                crate::transport::metadata(body, len, ENVELOPE_LIMIT as u64, &path)?,
            )))),
            Err(error) if error.code == Code::ReleaseMissing => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(super) fn remember(locked: &Locked, tag: &Tag, digest: Digest, bytes: &[u8]) -> Result<()> {
    let dir = locked.state();
    let key = tag_key(tag);
    if fsx::read_record::<Digest>(dir, &key)?.is_some_and(|prior| prior != digest) {
        return Err(Failure::integrity(format!(
            "signed record changed for {}",
            tag.canonical()
        )));
    }
    fsx::write_bytes(dir, &format!("record-{digest}.json"), bytes, 0o600)?;
    fsx::write_record(dir, &format!("record-{digest}.tag"), tag)?;
    fsx::write_record(dir, &key, &digest)
}

pub(super) fn check_pin_floor(tag: &Tag) -> Result<()> {
    crate::selection::check_pin_floor(tag, &FIRST_INLINE_RELEASE.trim().parse()?)
}

pub(super) enum Selection<'a> {
    Project(&'a Winner),
    Bootstrap(&'a crate::Channel),
    Inspect(&'a crate::Channel),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorization {
    sequence: u64,
    digest: Digest,
    envelope: String,
}

fn trust(store: &Store<'_>, authority: &super::Authority<'_>, refresh: bool) -> Result<Trust> {
    let embedded = Trust::update(authority.root, authority.grants, 0)?;
    let saved = store.read::<Authorization>("release-keys.json")?;
    let current = if let Some(saved) = &saved {
        let saved = Trust::cached(
            authority.root,
            saved.envelope.as_bytes(),
            saved.sequence,
            saved.digest,
        )?;
        if saved.sequence > embedded.sequence {
            saved
        } else {
            if saved.sequence == embedded.sequence
                && saved.payload_digest != embedded.payload_digest
            {
                return Err(Failure::integrity(
                    "release authorization changed at the same sequence",
                ));
            }
            embedded
        }
    } else {
        embedded
    };
    if !refresh {
        return Ok(current);
    }
    let bytes = crate::selection::read_statement(authority.catalog, Lookup::Authorization)?
        .ok_or_else(|| {
            Failure::new(Code::ReleaseMissing, "release key authorization is missing")
        })?;
    let incoming = Trust::update(authority.root, &bytes, 0)?;
    if incoming.sequence == current.sequence && incoming.payload_digest == current.payload_digest {
        return Ok(current);
    }
    if incoming.sequence <= current.sequence {
        return Err(Failure::integrity("replayed release key authorization"));
    }
    if store.read_only {
        return Ok(incoming);
    }
    let locked = super::lock(store.home, true)?.expect("created manager home");
    let prior = fsx::read_record::<Authorization>(locked.state(), "release-keys.json")?;
    if prior.as_ref().map(|p| (p.sequence, p.digest))
        != saved.as_ref().map(|p| (p.sequence, p.digest))
    {
        return Err(Failure::new(
            Code::Busy,
            "release authorization changed during resolution",
        ));
    }
    fsx::write_record(
        locked.state(),
        "release-keys.json",
        &Authorization {
            sequence: incoming.sequence,
            digest: incoming.payload_digest,
            envelope: String::from_utf8(bytes)
                .map_err(|_| Failure::integrity("invalid release authorization"))?,
        },
    )?;
    Ok(incoming)
}

pub(super) fn resolve(
    home: &Path,
    launcher: &Path,
    selection: Selection<'_>,
    authority: &super::Authority<'_>,
    offline: bool,
    state: Option<&OwnedFd>,
) -> Result<Resolution> {
    let store = Store {
        state,
        home,
        read_only: matches!(selection, Selection::Inspect(_)),
    };
    use crate::selection::{Request, Selector};
    if let Selection::Project(Winner {
        request: Request::Pinned(pin),
        ..
    }) = &selection
    {
        check_pin_floor(&pin.release)?;
    }
    let refresh = !offline
        && match &selection {
            Selection::Project(Winner {
                request: Request::Pinned(pin),
                ..
            }) => store.open(Lookup::Record(pin.record))?.is_none(),
            Selection::Project(Winner {
                request: Request::Published(Selector::Exact(tag)),
                ..
            })
            | Selection::Bootstrap(crate::Channel::Exact(tag))
            | Selection::Inspect(crate::Channel::Exact(tag)) => {
                store.open(Lookup::Tag(tag))?.is_none()
            }
            Selection::Project(Winner {
                request: Request::Record(_) | Request::Local { .. },
                ..
            }) => false,
            _ => true,
        };
    let trust = trust(&store, authority, refresh)?;
    let first = FIRST_INLINE_RELEASE.trim().parse()?;
    let resolver = Resolver {
        home,
        host: HOST,
        launcher,
        first_inline_release: &first,
        cached: &store,
        decisions: &store,
        remote: authority.catalog,
        trust: &trust,
        now: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::integrity("system clock predates release epoch"))?
            .as_secs(),
    };
    match selection {
        Selection::Project(winner) => resolver.resolve(winner, offline, &[]),
        Selection::Bootstrap(channel) | Selection::Inspect(channel) => {
            resolver.bootstrap(channel, offline, &[])
        }
    }
}

pub(super) fn recheck(
    locked: &Locked,
    authority: &super::Authority<'_>,
    release: &crate::selection::Release,
) -> Result<()> {
    let store = Store {
        home: locked.prefix(),
        state: Some(locked.state()),
        read_only: true,
    };
    trust(&store, authority, false)?.record(
        &release.envelope,
        &release.tag,
        Some(release.record),
    )?;
    Ok(())
}
