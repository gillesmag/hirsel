//! Offline authentication of registry log objects. Transport and persistence live with the caller.

// Slices H/I supply the production callers.
#![allow(dead_code)]

pub mod notes;
pub mod status;
mod tiles;

#[cfg(test)]
mod laws;

use crate::package_content::{Id, Root};
use crate::package_manifest::name::{Version, identifier, registry_scope, scoped};
use hirsel_core_ids::hex::decode_lower_32;
use hirsel_core_ids::hirsel_version::Core;
use notes::{Checkpoint, Log};
use serde_json::Value;
use std::fmt;
use ureq::http::Uri;

pub type Hash = [u8; 32];

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Trust,
    Note,
    Origin,
    Signature,
    WitnessQuorum,
    WitnessTime,
    Conflict { prior: Vec<u8>, candidate: Vec<u8> },
    MissingObject,
    Tile,
    Bundle,
    MerkleRoot,
    Entry,
    ReleaseClaim,
    StatusTransition,
    TakedownSignature,
    MissingEvidence,
    Advisory,
    AdvisoryJson,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Trust => "registry trust policy mismatch",
            Self::Note => "invalid registry checkpoint note",
            Self::Origin => "registry checkpoint origin mismatch",
            Self::Signature => "invalid registry checkpoint signature",
            Self::WitnessQuorum => "registry checkpoint is missing a pinned signature",
            Self::WitnessTime => {
                "registry checkpoint witness timestamp outside the freshness window"
            }
            Self::Conflict { .. } => "registry checkpoint does not extend the trusted head",
            Self::MissingObject => "required registry log object unavailable",
            Self::Tile => "invalid registry hash tile",
            Self::Bundle => "invalid registry entry bundle",
            Self::MerkleRoot => "registry objects do not match the checkpoint root",
            Self::Entry => "invalid registry log entry",
            Self::ReleaseClaim => "registry release entry does not match the request",
            Self::TakedownSignature => "invalid registry legal takedown signature",
            Self::StatusTransition => "invalid registry status transition",
            Self::MissingEvidence => "required registry status evidence unavailable",
            Self::Advisory => "invalid registry advisory evidence",
            Self::AdvisoryJson => "registry advisory evidence is not RFC 8785 canonical JSON",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy)]
pub struct ReleaseClaim<'a> {
    pub identity: &'a str,
    pub version: &'a str,
    pub root: Root,
    pub facts: Option<Hash>,
}

#[derive(Debug)]
pub struct Release {
    authority: String,
    checkpoint: Checkpoint,
    index: u64,
    identity: Id,
    version: Version,
    min_hirsel: Core,
    root: Root,
    facts: Hash,
    time: u64,
    generation: u64,
    signer: Value,
    intent: Hash,
}

impl Release {
    pub fn id(&self) -> &Id {
        &self.identity
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    /// The least Hirsel the release declares, as its signed row states it.
    pub fn min_hirsel(&self) -> Core {
        self.min_hirsel
    }

    pub fn root(&self) -> Root {
        self.root
    }

    pub fn facts(&self) -> Hash {
        self.facts
    }

    pub fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    pub fn index(&self) -> u64 {
        self.index
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn signer(&self) -> &Value {
        &self.signer
    }

    pub fn intent_digest(&self) -> Hash {
        self.intent
    }

    pub fn time(&self) -> u64 {
        self.time
    }
}

impl Checkpoint {
    /// Reads a release bundle and its proof from paths relative to the trusted log.
    pub fn release(
        &self,
        index: u64,
        claim: ReleaseClaim<'_>,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Release, Error> {
        let release = self.locate_release(index, claim.identity, claim.version, read)?;
        if claim.root != release.root
            || claim
                .facts
                .is_some_and(|expected| expected != release.facts)
        {
            return Err(Error::ReleaseClaim);
        }
        Ok(release)
    }

    pub fn locate_release(
        &self,
        index: u64,
        expected_id: &str,
        expected_version: &str,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Release, Error> {
        let row = self.release_entry(index, read)?;
        if row[0] != "release" || row[1] != expected_id || row[2] != expected_version {
            return Err(Error::ReleaseClaim);
        }
        self.parse_release(index, &row)
    }

    pub fn release_entry(
        &self,
        index: u64,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Value, Error> {
        self.log_entry(Log::Release, index, &mut read)
    }

    pub(crate) fn log_entry(
        &self,
        log: Log,
        index: u64,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Value, Error> {
        if self.log() != log {
            return Err(Error::Origin);
        }
        entry_json(&tiles::included_entry(
            self.size(),
            self.root(),
            index,
            &mut read,
        )?)
    }

    /// Finds the current generation carried by the newest scope authority row.
    /// The scope's current binding: the latest scope-bind or scope-rebind row in the log.
    pub(crate) fn scope_binding(
        &self,
        scope: &str,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Option<ScopeBinding>, Error> {
        if self.log() != Log::Release {
            return Err(Error::Origin);
        }
        for bundle in (0..self.size().div_ceil(tiles::WIDTH)).rev() {
            let bytes = tiles::included_bundle(self.size(), self.root(), bundle, &mut read)?;
            for entry in tiles::bundle_entries(&bytes, self.size(), bundle)?
                .into_iter()
                .rev()
            {
                let row = entry_json(entry)?;
                if let Some(binding) = scope_binding_row(&row, scope)? {
                    return Ok(Some(binding.binding));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn log_entries(
        &self,
        after: u64,
        wanted: impl Fn(&Value) -> bool,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<(u64, Value)>, Error> {
        if after > self.size() {
            return Err(Error::Entry);
        }
        let mut rows = Vec::new();
        for bundle in after / tiles::WIDTH..self.size().div_ceil(tiles::WIDTH) {
            let bytes = tiles::included_bundle(self.size(), self.root(), bundle, &mut read)?;
            let start = bundle * tiles::WIDTH;
            let entries = tiles::bundle_entries(&bytes, self.size(), bundle)?;
            for (offset, raw) in entries
                .into_iter()
                .enumerate()
                .skip(after.saturating_sub(start) as usize)
            {
                let row = entry_json(raw)?;
                if wanted(&row) {
                    rows.push((start + offset as u64, row));
                }
            }
        }
        Ok(rows)
    }

    pub(crate) fn scope_history(
        &self,
        scope: &str,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<ScopeHistory, Error> {
        if self.log() != Log::Release {
            return Err(Error::Origin);
        }
        let mut history = ScopeHistory::default();
        for bundle in 0..self.size().div_ceil(tiles::WIDTH) {
            let bytes = tiles::included_bundle(self.size(), self.root(), bundle, &mut read)?;
            for (offset, entry) in tiles::bundle_entries(&bytes, self.size(), bundle)?
                .into_iter()
                .enumerate()
            {
                let index = bundle * tiles::WIDTH + offset as u64;
                let row = entry_json(entry)?;
                if let Some(change) = scope_binding_row(&row, scope)? {
                    let generation = history
                        .changes
                        .last()
                        .map_or(0, |previous| previous.binding.generation);
                    if generation.checked_add(1) != Some(change.binding.generation) {
                        return Err(Error::Entry);
                    }
                    if generation == 0 {
                        history.initial_grants_wire = change.grants_wire.clone();
                    }
                    history.changes.push(ScopeChange {
                        binding: change.binding,
                        index,
                        time: change.time,
                        evidence: change.evidence,
                    });
                } else if row[0] == "release"
                    && let Some((name, _)) = row[1].as_str().and_then(|id| id.rsplit_once('@'))
                    && name
                        .rsplit_once('/')
                        .is_some_and(|(owner, _)| owner == scope)
                {
                    if history
                        .changes
                        .last()
                        .map(|change| change.binding.generation)
                        != row[8].as_str().and_then(decimal)
                    {
                        return Err(Error::Entry);
                    }
                    history.releases.push(self.parse_release(index, &row)?);
                }
            }
        }
        Ok(history)
    }

    pub(crate) fn single_bundle(&self) -> bool {
        self.log() == Log::Release && (1..=tiles::WIDTH).contains(&self.size())
    }

    fn single_release_bundle(
        &self,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<u8>, Error> {
        if !self.single_bundle() {
            return Err(Error::Bundle);
        }
        tiles::included_bundle(self.size(), self.root(), 0, &mut read)
    }

    pub fn release_tile(
        &self,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<u8>, Error> {
        let bytes = self.single_release_bundle(read)?;
        Ok(tiles::bundle_entries(&bytes, self.size(), 0)?
            .into_iter()
            .flat_map(tiles::leaf)
            .collect())
    }

    pub fn bundle_releases(
        &self,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<Release>, Error> {
        let bytes = self.single_release_bundle(read)?;
        let mut labels = std::collections::BTreeMap::new();
        for (index, bytes) in tiles::bundle_entries(&bytes, self.size(), 0)?
            .into_iter()
            .enumerate()
        {
            let row = entry_json(bytes)?;
            if row[0] == "release" {
                let leaf = self.parse_release(index as u64, &row)?;
                let label = (leaf.id().clone(), leaf.version().clone());
                if labels.insert(label, leaf).is_some() {
                    // Let targeted discovery diagnose conflicting release locators.
                    return Err(Error::ReleaseClaim);
                }
            }
        }
        Ok(labels.into_values().collect())
    }

    /// Recover a locator from authenticated history when a derived hint is absent.
    pub fn release_by_root(
        &self,
        root: Root,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Release, Error> {
        if self.log() != Log::Release {
            return Err(Error::Origin);
        }
        let wanted = hirsel_core_ids::hex::encode(&root.0);
        for bundle in 0..self.size().div_ceil(tiles::WIDTH) {
            let bytes = tiles::included_bundle(self.size(), self.root(), bundle, &mut read)?;
            for (offset, entry) in tiles::bundle_entries(&bytes, self.size(), bundle)?
                .into_iter()
                .enumerate()
            {
                let row = entry_json(entry)?;
                if row[0] == "release" && row[4] == wanted {
                    return self.parse_release(bundle * tiles::WIDTH + offset as u64, &row);
                }
            }
        }
        Err(Error::ReleaseClaim)
    }

    fn parse_release(&self, index: u64, row: &Value) -> Result<Release, Error> {
        let [
            tag,
            identity,
            version,
            min_hirsel,
            root,
            description,
            source,
            time,
            generation,
            compiler,
            facts,
            compressed_bytes,
            auth,
        ] = row.as_array().map(Vec::as_slice).ok_or(Error::Entry)?
        else {
            return Err(Error::Entry);
        };
        let identity = identity.as_str().ok_or(Error::Entry)?;
        let (name, major) = identity.rsplit_once('@').ok_or(Error::Entry)?;
        let version_text = version.as_str().ok_or(Error::Entry)?;
        let version = Version::parse(version_text).ok_or(Error::Entry)?;
        let min_hirsel = min_hirsel
            .as_str()
            .and_then(Core::parse)
            .filter(|minimum| *minimum >= Core::minimum_base())
            .ok_or(Error::Entry)?;
        let root = Root(json_digest(root).ok_or(Error::Entry)?);
        let facts = json_digest(facts).ok_or(Error::Entry)?;
        let time = time.as_str().and_then(decimal).ok_or(Error::Entry)?;
        let generation = generation
            .as_str()
            .and_then(decimal)
            .filter(|generation| *generation > 0)
            .ok_or(Error::Entry)?;
        if tag != "release"
            || !scoped(name)
            || decimal(major) != Some(u64::from(version.major))
            || !description.is_string()
            || !(source.is_null() || source.as_str().is_some_and(git_object_name))
            || json_digest(compiler).is_none()
            || compressed_bytes
                .as_str()
                .and_then(decimal)
                .is_none_or(|n| n == 0)
            || !valid_auth(auth)
        {
            return Err(Error::Entry);
        }
        Ok(Release {
            authority: self.authority().into(),
            checkpoint: self.clone(),
            index,
            identity: Id {
                name: name.into(),
                major: version.major,
            },
            version,
            min_hirsel,
            root,
            facts,
            time,
            generation,
            signer: auth[0].clone(),
            intent: json_digest(&auth[1]).ok_or(Error::Entry)?,
        })
    }
}

fn git_object_name(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub fn decimal(text: &str) -> Option<u64> {
    if text.is_empty()
        || (text.len() > 1 && text.starts_with('0'))
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

fn json_digest(value: &Value) -> Option<Hash> {
    decode_lower_32(value.as_str()?)
}

fn entry_json(bytes: &[u8]) -> Result<Value, Error> {
    let entry: Value = serde_json::from_slice(bytes).map_err(|_| Error::Entry)?;
    // Log rows and their nested auth fields contain only arrays, strings and null.
    // For these types serde_json's compact UTF-8 is the RFC 8785 representation.
    if serde_json::to_vec(&entry).map_err(|_| Error::Entry)? != bytes {
        return Err(Error::Entry);
    }
    Ok(entry)
}

/// A scope's committed generation and its grant set, as the log row states them.
#[derive(Clone, Debug)]
pub struct ScopeBinding {
    pub generation: u64,
    pub grants: Vec<Grant>,
}

/// The authority changes and releases included in one verified checkpoint for a scope.
#[derive(Default)]
pub struct ScopeHistory {
    pub changes: Vec<ScopeChange>,
    pub releases: Vec<Release>,
    pub initial_grants_wire: Value,
}

pub struct ScopeChange {
    pub binding: ScopeBinding,
    pub index: u64,
    pub time: u64,
    pub evidence: Option<Hash>,
}

struct DecodedBinding<'a> {
    binding: ScopeBinding,
    time: u64,
    evidence: Option<Hash>,
    grants_wire: &'a Value,
}

/// One grant of a committed grant set (registry.md §1): a subject and its role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub subject: Value,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    /// `packages` is `None` for every package of the scope; `advise` is whether `actions`
    /// holds `advise` beside `publish`.
    Publisher {
        packages: Option<Vec<String>>,
        advise: bool,
    },
}

/// An intent action a grant may authorize, with the package `NAME` it touches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action<'a> {
    Enroll,
    Publish(&'a str),
    Advise(&'a str),
    Rebind,
    Retire,
    Reinstate,
}

impl Grant {
    /// registry.md §1's role table: an owner may do every action but takedown; a publisher
    /// publishes only inside its `packages`, advises only with `advise`, and never rebinds,
    /// retires or reinstates.
    pub fn permits(&self, action: Action<'_>) -> bool {
        match (&self.role, action) {
            (Role::Owner, _) | (Role::Publisher { .. }, Action::Enroll) => true,
            (Role::Publisher { packages, .. }, Action::Publish(name)) => packages
                .as_ref()
                .is_none_or(|list| list.iter().any(|p| p == name)),
            (Role::Publisher { packages, advise }, Action::Advise(name)) => {
                *advise
                    && packages
                        .as_ref()
                        .is_none_or(|list| list.iter().any(|p| p == name))
            }
            (Role::Publisher { .. }, Action::Rebind | Action::Retire | Action::Reinstate) => false,
        }
    }
}

/// A grant set as registry.md §1 commits it: nonempty, sorted by each subject's canonical
/// bytes with no subject twice, at least one owner, and no `oidc` owner.
pub fn grant_set(value: &Value) -> Option<Vec<Grant>> {
    let grants = value
        .as_array()?
        .iter()
        .map(grant)
        .collect::<Option<Vec<_>>>()?;
    let keys = grants
        .iter()
        .map(|g| serde_json::to_vec(&g.subject))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut owners = grants.iter().filter(|g| g.role == Role::Owner).peekable();
    (keys.windows(2).all(|pair| pair[0] < pair[1])
        && owners.peek().is_some()
        && owners.all(|g| g.subject[0] != "oidc"))
    .then_some(grants)
}

fn grant(value: &Value) -> Option<Grant> {
    let (subject, role) = match value.as_array()?.as_slice() {
        [tag, subject] if tag == "owner" => (subject, Role::Owner),
        [tag, subject, packages, actions] if tag == "publisher" => {
            let packages = match packages {
                Value::Null => None,
                packages => {
                    let names = packages
                        .as_array()?
                        .iter()
                        .map(|name| name.as_str().filter(|n| identifier(n)).map(str::to_owned))
                        .collect::<Option<Vec<_>>>()?;
                    if names.is_empty() || !names.windows(2).all(|pair| pair[0] < pair[1]) {
                        return None;
                    }
                    Some(names)
                }
            };
            let advise = match actions.as_array()?.as_slice() {
                [only] if only == "publish" => false,
                [first, second] if first == "advise" && second == "publish" => true,
                _ => return None,
            };
            (subject, Role::Publisher { packages, advise })
        }
        _ => return None,
    };
    valid_subject(subject).then(|| Grant {
        subject: subject.clone(),
        role,
    })
}

fn scope_binding_row<'a>(row: &'a Value, scope: &str) -> Result<Option<DecodedBinding<'a>>, Error> {
    let fields = row.as_array().map(Vec::as_slice).ok_or(Error::Entry)?;
    let (generation, grants, time, auth, evidence) = match fields {
        [tag, row_scope, grants, digest, time, auth]
            if tag == "scope-bind" && row_scope == scope =>
        {
            (
                1,
                grants,
                time,
                auth,
                Some(json_digest(digest).ok_or(Error::Entry)?),
            )
        }
        [tag, row_scope, old_generation, grants, time, auth]
            if tag == "scope-rebind" && row_scope == scope =>
        {
            let generation = old_generation
                .as_str()
                .and_then(decimal)
                .filter(|old| *old > 0)
                .and_then(|old| old.checked_add(1))
                .ok_or(Error::Entry)?;
            (generation, grants, time, auth, None)
        }
        [tag, row_scope, ..]
            if matches!(tag.as_str(), Some("scope-bind" | "scope-rebind"))
                && row_scope == scope =>
        {
            return Err(Error::Entry);
        }
        _ => return Ok(None),
    };
    if !registry_scope(scope) || !valid_auth(auth) {
        return Err(Error::Entry);
    }
    let time = time.as_str().and_then(decimal).ok_or(Error::Entry)?;
    let binding = ScopeBinding {
        generation,
        grants: grant_set(grants).ok_or(Error::Entry)?,
    };
    Ok(Some(DecodedBinding {
        binding,
        time,
        evidence,
        grants_wire: grants,
    }))
}

/// A subject's wire value (registry.md §1): `["ml-dsa-65",key]`, `["ed25519",key]`,
/// `["sk-ed25519",key,application]` or `["oidc",issuer,repo_id,workflow,environment]`.
pub fn valid_subject(subject: &Value) -> bool {
    let Some(fields) = subject.as_array().map(Vec::as_slice) else {
        return false;
    };
    let positive =
        |s: &str| !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit());
    match fields {
        [tag, key] if tag == "ml-dsa-65" => canonical_base64(key, 1952),
        [tag, key] if tag == "ed25519" => canonical_base64(key, 32),
        [tag, key, application] if tag == "sk-ed25519" => {
            canonical_base64(key, 32) && application.as_str().is_some_and(|a| !a.is_empty())
        }
        [tag, issuer, repo_id, workflow, environment] if tag == "oidc" => {
            let uri = issuer
                .as_str()
                .filter(|s| s.starts_with("https://") && !s.contains('#'))
                .and_then(|s| s.parse::<Uri>().ok());
            uri.is_some_and(|uri| {
                uri.scheme_str() == Some("https")
                    && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
            }) && repo_id.as_str().is_some_and(positive)
                && workflow
                    .as_str()
                    .is_some_and(|path| !path.is_empty() && !path.starts_with('/'))
                && (environment.is_null() || environment.as_str().is_some_and(|e| !e.is_empty()))
        }
        _ => false,
    }
}

fn valid_auth(auth: &Value) -> bool {
    let Some([subject, intent, token, signature]) = auth.as_array().map(Vec::as_slice) else {
        return false;
    };
    if !valid_subject(subject) || json_digest(intent).is_none() {
        return false;
    }
    // A key proof of exactly 64 bytes is a raw Ed25519 signature; any other is an SSHSIG blob.
    let proof = || signature.as_str().and_then(decode_base64);
    let sshsig = |bytes: &[u8]| bytes.len() != 64 && bytes.starts_with(b"SSHSIG");
    match subject[0].as_str() {
        Some("ml-dsa-65") => token.is_null() && proof().is_some_and(|p| p.len() == 3309),
        Some("ed25519") => token.is_null() && proof().is_some_and(|p| p.len() == 64 || sshsig(&p)),
        Some("sk-ed25519") => token.is_null() && proof().is_some_and(|p| sshsig(&p)),
        Some("oidc") => json_digest(token).is_some() && signature.is_null(),
        _ => false,
    }
}

fn canonical_base64(value: &Value, length: usize) -> bool {
    value
        .as_str()
        .and_then(decode_base64)
        .is_some_and(|bytes| bytes.len() == length)
}

pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn digit(byte: u8) -> Option<u32> {
        Some(u32::from(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        }))
    }

    let blocks = text.as_bytes().as_chunks::<4>();
    if !blocks.1.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(blocks.0.len() * 3);
    for (i, &[a, b, c, d]) in blocks.0.iter().enumerate() {
        let leading = digit(a)? << 18 | digit(b)? << 12;
        let value = match (c, d) {
            (b'=', b'=') if i + 1 == blocks.0.len() && leading & 0xffff == 0 => {
                output.push((leading >> 16) as u8);
                continue;
            }
            (c, b'=') if i + 1 == blocks.0.len() => {
                let value = leading | digit(c)? << 6;
                if value & 0xff != 0 {
                    return None;
                }
                output.extend_from_slice(&value.to_be_bytes()[1..3]);
                continue;
            }
            (c, d) => leading | digit(c)? << 6 | digit(d)?,
        };
        output.extend_from_slice(&value.to_be_bytes()[1..]);
    }
    Some(output)
}
