use crate::{
    Code, Digest, Failure, Locked, ReleaseSource, Result, Tag, fsx,
    host::HOST,
    selection::{Catalog, Checkpoint, Decisions, Lookup, Resolution, Resolver, Winner},
    statements::{ENVELOPE_LIMIT, Record, Trust},
};
use rustix::fd::OwnedFd;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const FIRST_INLINE_RELEASE: &str = include_str!("../../../../docs/spec/inline-toolchain-floor");
pub(super) const ROOT: &[u8; 32] =
    include_bytes!("../../../../tools/toolchain-dist/release-trust/root.pub");
pub(super) const KEYS: &[u8] =
    include_bytes!("../../../../tools/toolchain-dist/release-trust/keys.json");

/// Load the compiled-in release trust anchor (`root.pub` + `keys.json`), upgrading read-only
/// to any root-verified higher-sequence `release-keys.json` cached in `$HIRSEL_HOME/.install`.
pub fn embedded_release_trust() -> Result<Trust> {
    let embedded = Trust::update(ROOT, KEYS, 0)?;
    let Some(home) = std::env::var_os("HIRSEL_HOME")
        .map(PathBuf::from)
        .or_else(|| hirsel_dirs::home().map(|home| home.join(".hirsel")))
    else {
        return Ok(embedded);
    };
    let path = home.join(crate::install::STATE).join("release-keys.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(embedded);
    };
    let Ok(cached) = serde_json::from_slice::<Authorization>(&bytes) else {
        return Ok(embedded);
    };
    if cached.sequence <= embedded.sequence {
        return Ok(embedded);
    }
    Ok(Trust::cached(
        ROOT,
        cached.envelope.as_bytes(),
        cached.sequence,
        cached.digest,
    )
    .unwrap_or(embedded))
}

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

/// Where the site publishes one statement below `/releases/v2/`. The three
/// channel pointers share one object and are named by slot.
fn published<'a>(key: &Lookup<'a>) -> (String, Option<&'a str>) {
    match key {
        Lookup::Pointer(name @ ("pre" | "stable" | "latest")) => ("channels".into(), Some(name)),
        Lookup::Authorization => ("keys".into(), None),
        Lookup::Record(d) => (format!("records/{d}"), None),
        Lookup::Tag(t) => (format!("tags/{}", t.canonical()), None),
        Lookup::Pointer(name @ ("canary" | "nightly")) => (format!("rolling/{name}"), None),
        Lookup::Pointer(name) => match name.strip_prefix("commit:") {
            Some(commit) => (format!("commits/{commit}"), None),
            None => (format!("series/{name}"), None),
        },
    }
}

fn limit(slot: Option<&str>) -> u64 {
    match slot {
        Some(_) => 3 * ENVELOPE_LIMIT as u64 + 1024,
        None => ENVELOPE_LIMIT as u64,
    }
}

fn statement(bytes: Vec<u8>, slot: Option<&str>) -> Result<Option<Box<dyn Read>>> {
    let bytes = match slot {
        Some(name) => crate::statements::channel_envelope(&bytes, name)?,
        None => Some(bytes),
    };
    Ok(bytes.map(|b| Box::new(std::io::Cursor::new(b)) as Box<dyn Read>))
}

impl Catalog for ReleaseSource {
    fn open(&self, key: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>> {
        let (path, slot) = published(&key);
        let url = format!(
            "https://hirsel.ai/releases/v2/{}.json",
            path.replace('+', "%2B")
        );
        match self.get(&url, &path) {
            Ok((body, len)) => statement(
                crate::transport::metadata(body, len, limit(slot), &path)?,
                slot,
            ),
            Err(error) if error.code == Code::ReleaseMissing => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Signed statements laid out in a directory as the site publishes them.
/// The bytes are untrusted. The resolver verifies each one as it would a
/// fetched statement.
pub struct Mirror(PathBuf);

impl Mirror {
    pub fn new(directory: &Path) -> Result<Self> {
        if !directory.is_dir() {
            return Err(Failure::input(
                "catalog",
                format!("{} is not a directory", directory.display()),
            ));
        }
        Ok(Self(directory.to_owned()))
    }
}

impl Catalog for Mirror {
    fn open(&self, key: Lookup<'_>) -> Result<Option<Box<dyn Read + '_>>> {
        let (path, slot) = published(&key);
        let file = match std::fs::File::open(self.0.join(format!("{path}.json"))) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Failure::filesystem("open catalog statement", e)),
        };
        let mut bytes = Vec::new();
        file.take(limit(slot) + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Failure::filesystem("read catalog statement", e))?;
        if bytes.len() as u64 > limit(slot) {
            return Err(Failure::integrity(format!("{path} exceeds its size limit")));
        }
        statement(bytes, slot)
    }
}

fn cached_record(dir: &OwnedFd, tag: &Tag, digest: Digest) -> Result<Record> {
    let path = format!("record-{digest}.json");
    let file = fsx::open_owned_file(dir, &path)?
        .ok_or_else(|| Failure::integrity(format!("missing cached release record {digest}")))?;
    let mut bytes = Vec::new();
    file.take(ENVELOPE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::filesystem("read cached release record", error))?;
    Record::cached(&bytes, tag, digest)
}

pub(super) fn same_cached_release(
    dir: &OwnedFd,
    tag: &Tag,
    first: Digest,
    other: Digest,
) -> Result<bool> {
    if first == other {
        return Ok(true);
    }
    let previous: Option<Tag> = fsx::read_record(dir, &format!("record-{other}.tag"))?;
    if previous.as_ref() != Some(tag) {
        return Ok(false);
    }
    let first = cached_record(dir, tag, first)?;
    let other = cached_record(dir, tag, other)?;
    Ok(first.appends(&other) || other.appends(&first))
}

pub(super) fn same_release(
    dir: &OwnedFd,
    release: &crate::selection::Release,
    digest: Digest,
) -> Result<bool> {
    if release.record == digest {
        return Ok(true);
    }
    let previous: Option<Tag> = fsx::read_record(dir, &format!("record-{digest}.tag"))?;
    if previous.as_ref() != Some(&release.tag) {
        return Ok(false);
    }
    let before = cached_record(dir, &release.tag, digest)?;
    let candidate = Record::cached(&release.envelope, &release.tag, release.record)?;
    Ok(candidate.appends(&before) || before.appends(&candidate))
}

pub(super) fn remember(locked: &Locked, tag: &Tag, digest: Digest, bytes: &[u8]) -> Result<()> {
    let dir = locked.state();
    let key = tag_key(tag);
    let mut select = true;
    if let Some(prior) = fsx::read_record::<Digest>(dir, &key)?
        && prior != digest
    {
        let before = cached_record(dir, tag, prior)?;
        let candidate = Record::cached(bytes, tag, digest)?;
        select = candidate.appends(&before);
        if !select && !before.appends(&candidate) {
            return Err(Failure::integrity(format!(
                "signed record replaced published hosts for {}",
                tag.canonical()
            )));
        }
    }
    fsx::write_bytes(dir, &format!("record-{digest}.json"), bytes, 0o600)?;
    fsx::write_record(dir, &format!("record-{digest}.tag"), tag)?;
    if select {
        fsx::write_record(dir, &key, &digest)?;
    }
    Ok(())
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
    targets: &[String],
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
        Selection::Project(winner) => resolver.resolve(winner, offline, targets),
        Selection::Bootstrap(channel) | Selection::Inspect(channel) => {
            resolver.bootstrap(channel, offline, targets)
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
