//! Signed release statements. Verification takes bytes, caller-owned trust state
//! and lookup identity. It never opens a file, reads a clock or contacts a server.
use crate::{Digest, Failure, Result, Tag};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeSet, fmt, marker::PhantomData};

pub const ENVELOPE_LIMIT: usize = 128 * 1024;
const RECORD: &[u8] = b"hirsel.release.record.v2\0";
const POINTER: &[u8] = b"hirsel.release.pointer.v2\0";
const KEYS: &[u8] = b"hirsel.release.keys.v2\0";
const CHANNEL_AND_SERIES: &str = "channel-and-series";

fn require(condition: bool, reason: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Failure::integrity(reason))
    }
}

// serde's derived struct visitor also accepts positional arrays. Wire objects
// must be JSON maps, including each element of a host, asset or grant list.
struct Object<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Map<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Map<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                a: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(a)).map(Object)
            }
        }
        d.deserialize_map(Map(PhantomData))
    }
}

fn objects<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<T>, D::Error> {
    Ok(Vec::<Object<T>>::deserialize(d)?
        .into_iter()
        .map(|v| v.0)
        .collect())
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice::<Object<T>>(bytes)
        .map(|v| v.0)
        .map_err(|e| Failure::integrity(format!("invalid release JSON: {e}")))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    key_id: Digest,
    payload: String,
    signature: String,
}

/// The site serves all three channel slots in one bounded object. Each
/// populated slot carries a separately signed pointer.
pub(crate) fn channel_envelope(bytes: &[u8], name: &str) -> Result<Option<Vec<u8>>> {
    fn slot<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<Envelope>, D::Error> {
        Ok(Option::<Object<Envelope>>::deserialize(d)?.map(|object| object.0))
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Channels {
        #[serde(deserialize_with = "slot")]
        latest: Option<Envelope>,
        #[serde(deserialize_with = "slot")]
        stable: Option<Envelope>,
        #[serde(deserialize_with = "slot")]
        pre: Option<Envelope>,
    }
    let channels: Channels = parse(bytes)?;
    let selected = match name {
        "stable" => channels.stable,
        "latest" => channels.latest,
        "pre" => channels.pre,
        _ => return Err(Failure::input("channel", "unknown release channel")),
    };
    selected
        .map(|value| serde_json::to_vec(&value).map_err(|e| Failure::integrity(e.to_string())))
        .transpose()
}

fn b64(text: &str) -> Result<Vec<u8>> {
    STANDARD
        .decode(text)
        .map_err(|_| Failure::integrity("invalid standard base64"))
}

impl Envelope {
    fn read(bytes: &[u8]) -> Result<Self> {
        require(bytes.len() <= ENVELOPE_LIMIT, "oversize release envelope")?;
        parse(bytes)
    }

    fn open(&self, domain: &[u8], public: &[u8; 32]) -> Result<Vec<u8>> {
        require(self.key_id == Digest::of(public), "wrong signing key")?;
        let payload = b64(&self.payload)?;
        let sig = b64(&self.signature)?;
        UnparsedPublicKey::new(&ED25519, public)
            .verify(&[domain, &payload].concat(), &sig)
            .map_err(|_| Failure::integrity("invalid release signature"))?;
        Ok(payload)
    }
}

fn seal(domain: &[u8], key: &Ed25519KeyPair, bytes: &[u8]) -> Result<Vec<u8>> {
    let public = key.public_key().as_ref();
    let envelope = Envelope {
        key_id: Digest::of(public),
        payload: STANDARD.encode(bytes),
        signature: STANDARD.encode(key.sign(&[domain, bytes].concat()).as_ref()),
    };
    let result = serde_json::to_vec(&envelope).map_err(|e| Failure::integrity(e.to_string()))?;
    require(result.len() <= ENVELOPE_LIMIT, "oversize release envelope")?;
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Record,
    Pointer,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    public_key: String,
    role: Role,
    scope: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    schema: u8,
    sequence: u64,
    #[serde(deserialize_with = "objects")]
    keys: Vec<Grant>,
}

pub struct Trust {
    keys: Keys,
    pub sequence: u64,
    pub payload_digest: Digest,
}

impl Trust {
    /// Import a new root-signed version. Persist its bytes and high-water mark atomically.
    pub fn update(root: &[u8; 32], bytes: &[u8], previous_sequence: u64) -> Result<Self> {
        let raw = Envelope::read(bytes)?.open(KEYS, root)?;
        let keys: Keys = parse(&raw)?;
        require(
            keys.schema == 2 && keys.sequence > previous_sequence,
            "stale or unsupported key authorization",
        )?;
        let mut ids = BTreeSet::new();
        for grant in &keys.keys {
            let public = b64(&grant.public_key)?;
            require(
                public.len() == 32 && public != root && ids.insert((public, grant.role)),
                "invalid or duplicate delegated key",
            )?;
            let valid = match grant.role {
                Role::Record => Tag::try_from(grant.scope.clone()).is_ok(),
                Role::Pointer => grant.scope == CHANNEL_AND_SERIES || valid_selector(&grant.scope),
            };
            require(grant.scope == "*" || valid, "invalid key scope")?;
        }
        Ok(Self {
            sequence: keys.sequence,
            keys,
            payload_digest: Digest::of(&raw),
        })
    }

    /// Reopen the exact version already committed with the local trust checkpoint.
    pub fn cached(root: &[u8; 32], bytes: &[u8], sequence: u64, digest: Digest) -> Result<Self> {
        let trust = Self::update(root, bytes, 0)?;
        require(
            trust.sequence == sequence && trust.payload_digest == digest,
            "cached trust checkpoint mismatch",
        )?;
        Ok(trust)
    }

    fn open(&self, bytes: &[u8], role: Role, scope: &str, domain: &[u8]) -> Result<Vec<u8>> {
        let envelope = Envelope::read(bytes)?;
        for grant in &self.keys.keys {
            let in_scope = grant.scope == "*"
                || grant.scope == scope
                || (role == Role::Pointer
                    && grant.scope == CHANNEL_AND_SERIES
                    && channel_or_series(scope));
            if grant.role == role && in_scope {
                let public: [u8; 32] = b64(&grant.public_key)?
                    .try_into()
                    .map_err(|_| Failure::integrity("invalid Ed25519 key"))?;
                if envelope.key_id == Digest::of(&public) {
                    return envelope.open(domain, &public);
                }
            }
        }
        Err(Failure::integrity("unauthorized signer for release scope"))
    }

    pub fn record(
        &self,
        bytes: &[u8],
        tag: &Tag,
        expected: Option<Digest>,
    ) -> Result<(Record, Digest)> {
        let raw = self.open(bytes, Role::Record, &tag.canonical(), RECORD)?;
        let digest = Digest::of(&raw);
        require(
            expected.is_none_or(|d| d == digest),
            "record digest mismatch",
        )?;
        let record: Record = parse(&raw)?;
        require(&record.tag == tag, "record tag mismatch")?;
        record.validate()?;
        Ok((record, digest))
    }

    pub fn pointer(
        &self,
        bytes: &[u8],
        selector: &str,
        now: u64,
        previous_sequence: u64,
    ) -> Result<Pointer> {
        let raw = self.open(bytes, Role::Pointer, selector, POINTER)?;
        let p: Pointer = parse(&raw)?;
        require(
            p.schema == 2 && p.selector == selector && p.matches_tag(),
            "pointer selector or tag mismatch",
        )?;
        require(p.sequence > previous_sequence, "replayed pointer sequence")?;
        require(
            p.valid_from <= now && now < p.expires,
            "pointer outside validity interval",
        )?;
        Ok(p)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub schema: u8,
    pub tag: Tag,
    pub commit: String,
    pub class: Class,
    pub published_at: u64,
    pub sums_sha256: Digest,
    #[serde(deserialize_with = "objects")]
    pub hosts: Vec<Host>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Stable,
    Pre,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub host: String,
    pub name: String,
    pub size: u64,
    pub sha256: Digest,
    pub targets: Vec<String>,
    #[serde(deserialize_with = "objects")]
    pub assets: Vec<Asset>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetRole {
    Worker,
    Launcher,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub role: AssetRole,
    pub name: String,
    pub host: String,
    pub sha256: Digest,
}

impl Asset {
    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        require(
            Digest::of(bytes) == self.sha256,
            "release helper digest mismatch",
        )
    }
}

fn triple(s: &str) -> bool {
    s.split('-').count() >= 3
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}
fn commit(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl Record {
    fn validate(&self) -> Result<()> {
        require(
            self.schema == 2 && commit(&self.commit) && self.published_at > 0,
            "invalid release identity",
        )?;
        require(
            (self.class == Class::Stable) == self.tag.version().pre.is_empty(),
            "release class mismatch",
        )?;
        let mut hosts = BTreeSet::new();
        require(!self.hosts.is_empty(), "missing release hosts")?;
        for h in &self.hosts {
            require(
                triple(&h.host) && hosts.insert(&h.host),
                "invalid or duplicate host",
            )?;
            require(
                h.name == self.tag.asset(&h.host) && h.size > 0,
                "archive name or size mismatch",
            )?;
            let mut targets = BTreeSet::new();
            require(
                h.targets.iter().all(|t| triple(t) && targets.insert(t))
                    && targets.contains(&h.host),
                "invalid bundled target inventory",
            )?;
            let mut roles = BTreeSet::new();
            for a in &h.assets {
                let prefix = match a.role {
                    AssetRole::Worker => "hirsel-install",
                    AssetRole::Launcher => "hirsel-launcher",
                };
                require(
                    roles.insert(a.role)
                        && a.host == h.host
                        && a.name == format!("{prefix}-{}", h.host),
                    "release helper identity mismatch",
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pointer {
    pub schema: u8,
    pub sequence: u64,
    pub valid_from: u64,
    pub expires: u64,
    pub selector: String,
    pub tag: Tag,
    pub record_sha256: Digest,
}

fn valid_selector(s: &str) -> bool {
    channel_or_series(s) || s.strip_prefix("commit:").is_some_and(commit)
}

fn channel_or_series(s: &str) -> bool {
    matches!(s, "stable" | "latest" | "pre")
        || s.split_once('.').is_some_and(|(major, minor)| {
            [major, minor]
                .iter()
                .all(|s| s.parse::<u64>().is_ok_and(|n| n.to_string() == **s))
        })
}
impl Pointer {
    fn matches_tag(&self) -> bool {
        let v = self.tag.version();
        match self.selector.as_str() {
            "stable" => v.pre.is_empty(),
            "pre" => !v.pre.is_empty(),
            "latest" => true,
            s if s.starts_with("commit:") => valid_selector(s),
            s => v.pre.is_empty() && s == format!("{}.{}", v.major, v.minor),
        }
    }

    /// Check all signed pointer bindings, including a commit selector, against the record.
    pub fn record(&self, trust: &Trust, bytes: &[u8]) -> Result<Record> {
        let (record, _) = trust.record(bytes, &self.tag, Some(self.record_sha256))?;
        require(
            self.selector
                .strip_prefix("commit:")
                .is_none_or(|c| c == record.commit),
            "pointer commit mismatch",
        )?;
        Ok(record)
    }
}

/// Sign root metadata only after validating its grants with the same reader.
pub fn authorize(key: &Ed25519KeyPair, bytes: &[u8]) -> Result<Vec<u8>> {
    let envelope = seal(KEYS, key, bytes)?;
    let root = key
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| Failure::integrity("invalid root key"))?;
    Trust::update(root, &envelope, 0)?;
    Ok(envelope)
}

/// The producer has already checked the qualification evidence and asset bytes.
/// Verify the output against the installed delegation before returning it.
pub fn sign_record(
    trust: &Trust,
    key: &Ed25519KeyPair,
    bytes: &[u8],
    tag: &Tag,
) -> Result<Vec<u8>> {
    let envelope = seal(RECORD, key, bytes)?;
    trust.record(&envelope, tag, None)?;
    Ok(envelope)
}

pub fn sign_pointer(
    trust: &Trust,
    key: &Ed25519KeyPair,
    bytes: &[u8],
    selector: &str,
    now: u64,
    previous_sequence: u64,
    record: &[u8],
) -> Result<Vec<u8>> {
    let envelope = seal(POINTER, key, bytes)?;
    trust
        .pointer(&envelope, selector, now, previous_sequence)?
        .record(trust, record)?;
    Ok(envelope)
}

#[cfg(test)]
mod tests;
