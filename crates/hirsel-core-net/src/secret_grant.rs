use crate::secret_aead::{AeadAlg, AeadMode};
use crate::secret_kdf::{Wiped, sha256_wiped};
use crate::{Name, Pattern};
use std::sync::Arc;

mod import_spend;
pub use import_spend::{ImportKind, ImportRefusal, ImportSpend, Spending};

/// Non-import uses of a Secret other than `tls_send` and `mtls_client_id`
/// (TLS-5), as a set. `mac`
/// permits verification too, so its set holds `VERIFY` as well, and an
/// intersection is the bitwise and.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SecretUse(u32);

/// The sole authority on an imported packet key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportUse {
    SrtpSend,
    SrtpReceive,
    TrafficSend,
    TrafficReceive,
    QuicEarlySend,
    QuicEarlyReceive,
    Sframe(SframeDirection),
}

impl ImportUse {
    pub fn reserves_sender(self) -> bool {
        matches!(
            self,
            Self::QuicEarlySend | Self::Sframe(SframeDirection::Send { .. })
        )
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "srtp_import(send)" => Self::SrtpSend,
            "srtp_import(receive)" => Self::SrtpReceive,
            "quic_early_import(send)" => Self::QuicEarlySend,
            "quic_early_import(receive)" => Self::QuicEarlyReceive,
            "traffic_import(send)" => Self::TrafficSend,
            "traffic_import(receive)" => Self::TrafficReceive,
            _ => Self::Sframe(SframeDirection::parse(text)?),
        })
    }

    fn text(self) -> String {
        match self {
            Self::SrtpSend => "srtp_import(send)".to_owned(),
            Self::SrtpReceive => "srtp_import(receive)".to_owned(),
            Self::QuicEarlySend => "quic_early_import(send)".to_owned(),
            Self::QuicEarlyReceive => "quic_early_import(receive)".to_owned(),
            Self::TrafficSend => "traffic_import(send)".to_owned(),
            Self::TrafficReceive => "traffic_import(receive)".to_owned(),
            Self::Sframe(direction) => direction.text(),
        }
    }
}

/// The KID directions of an `sframe_import` use (TLS-8, SFrame schedules).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SframeDirection {
    /// Opens every KID and seals none.
    Receive,
    /// Seals exactly the KIDs of the block `kid ≤ KID < kid + 2^bits` and opens the rest.
    Send { kid: u64, bits: u8 },
}

impl SframeDirection {
    /// The widest block, `2^16` KIDs.
    pub const MAX_BITS: u8 = 16;

    /// Whether `kid` lies in a send block. A receive import has no block.
    pub fn in_block(self, kid: u64) -> bool {
        self.overlaps(kid, kid)
    }

    /// Whether a nonempty inclusive KID range intersects the send block.
    pub(crate) fn overlaps(self, first: u64, last: u64) -> bool {
        match self {
            Self::Receive => false,
            Self::Send { kid, bits } => {
                let block = kid >> bits;
                first >> bits <= block && block <= last >> bits
            }
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let inner = text.strip_prefix("sframe_import(")?.strip_suffix(')')?;
        if inner == "receive" {
            return Some(Self::Receive);
        }
        let mut fields = inner.strip_prefix("send,")?.split(',');
        let (kid, bits) = (fields.next()?, fields.next()?);
        if fields.next().is_some() {
            return None;
        }
        let minimal = |field: &str| {
            !field.is_empty()
                && field.bytes().all(|b| b.is_ascii_digit())
                && (field == "0" || !field.starts_with('0'))
        };
        if !minimal(kid) || !minimal(bits) {
            return None;
        }
        let kid: u64 = kid.parse().ok()?;
        let bits: u8 = bits.parse().ok()?;
        (bits <= Self::MAX_BITS && kid & ((1 << bits) - 1) == 0).then_some(Self::Send { kid, bits })
    }

    fn text(self) -> String {
        match self {
            Self::Receive => "sframe_import(receive)".to_owned(),
            Self::Send { kid, bits } => format!("sframe_import(send,{kid},{bits})"),
        }
    }
}

impl SecretUse {
    pub const VERIFY: Self = Self(1);
    pub const MAC: Self = Self(2 | 1);
    pub const SIGN_ED25519: Self = Self(4);
    pub const SIGN_P256: Self = Self(8);
    pub const SIGN_RS256: Self = Self(16);
    pub const WRAP: Self = Self(32);
    pub const KDF: Self = Self(128);
    pub const DIGEST: Self = Self(1 << 18);
    /// `tls.accept` with the secret as the server's private key (TLS-9).
    pub const TLS_SERVE: Self = Self(1 << 19);
    /// `secret.redactor` over the secret: an equality oracle for each of its
    /// lines (TLS-5, redaction). A policy that holds it holds its length
    /// class too, the `<max bytes>` of `redact(<max bytes>)`.
    pub const REDACT: Self = Self(1 << 20);
    pub const SIGN_MLDSA65: Self = Self(1 << 21);
    /// `secret.sign_key_from_seed` with the secret as the seed of a key
    /// (TLS-5, signing keys). A seed use stands alone in its policy.
    pub const SEED_ED25519: Self = Self(1 << 22);
    pub const SEED_MLDSA65: Self = Self(1 << 23);
    pub const TLS_PSK_SHA256: Self = Self(1 << 24);
    pub const TLS_PSK_SHA384: Self = Self(1 << 25);
    pub const TLS_TICKET: Self = Self(1 << 26);
    /// `hse1.open` and `hse1.recipient` with the secret as the 64-byte
    /// ML-KEM-1024 seed of one HSE1 recipient (TLS-5).
    pub const STORE_RESTORE: Self = Self(1 << 27);
    const EXCLUSIVE: Self = Self(
        Self::SEED.0
            | Self::TLS_PSK_SHA256.0
            | Self::TLS_PSK_SHA384.0
            | Self::TLS_TICKET.0
            | Self::STORE_RESTORE.0,
    );
    const SEED: Self = Self(Self::SEED_ED25519.0 | Self::SEED_MLDSA65.0);

    pub const fn aead(alg: AeadAlg, mode: AeadMode) -> Self {
        let open = 1 << (8 + 2 * alg as u32);
        match mode {
            AeadMode::Open => Self(open),
            AeadMode::Seal => Self(open | (open << 1)),
        }
    }

    const AEAD: Self = Self(
        Self::aead(AeadAlg::ChaCha20Poly1305, AeadMode::Seal).0
            | Self::aead(AeadAlg::Aes128Gcm, AeadMode::Seal).0
            | Self::aead(AeadAlg::Aes256Gcm, AeadMode::Seal).0,
    );

    /// Each use word in canonical order, with a use ahead of any it implies.
    const WORDS: [(&str, Self); 23] = [
        ("tls_serve", Self::TLS_SERVE),
        ("tls_ticket", Self::TLS_TICKET),
        ("store_restore", Self::STORE_RESTORE),
        ("tls_psk(sha256)", Self::TLS_PSK_SHA256),
        ("tls_psk(sha384)", Self::TLS_PSK_SHA384),
        ("mac", Self::MAC),
        ("verify", Self::VERIFY),
        ("kdf", Self::KDF),
        ("digest", Self::DIGEST),
        ("sign(ed25519)", Self::SIGN_ED25519),
        ("sign(p256)", Self::SIGN_P256),
        ("sign(rs256)", Self::SIGN_RS256),
        ("sign(mldsa65)", Self::SIGN_MLDSA65),
        ("seed(ed25519)", Self::SEED_ED25519),
        ("seed(mldsa65)", Self::SEED_MLDSA65),
        (
            "aead(chacha20-poly1305)",
            Self::aead(AeadAlg::ChaCha20Poly1305, AeadMode::Seal),
        ),
        (
            "aead(aes128-gcm)",
            Self::aead(AeadAlg::Aes128Gcm, AeadMode::Seal),
        ),
        (
            "aead(aes256-gcm)",
            Self::aead(AeadAlg::Aes256Gcm, AeadMode::Seal),
        ),
        (
            "open(chacha20-poly1305)",
            Self::aead(AeadAlg::ChaCha20Poly1305, AeadMode::Open),
        ),
        (
            "open(aes128-gcm)",
            Self::aead(AeadAlg::Aes128Gcm, AeadMode::Open),
        ),
        (
            "open(aes256-gcm)",
            Self::aead(AeadAlg::Aes256Gcm, AeadMode::Open),
        ),
        ("wrap", Self::WRAP),
        ("redact", Self::REDACT),
    ];

    pub fn permits(self, needed: Self) -> bool {
        self.0 & needed.0 == needed.0
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The use a bare word spells. `redact` is never bare: its row only
    /// places `redact(<max bytes>)` in the canonical order.
    fn word(word: &str) -> Option<Self> {
        Self::WORDS
            .iter()
            .find(|(w, u)| *w == word && *u != Self::REDACT)
            .map(|&(_, u)| u)
    }

    /// The class of `redact(<max bytes>)`: a decimal `u64` with no sign and
    /// no leading zero.
    fn redact_class(token: &str) -> Option<u64> {
        let max = token.strip_prefix("redact(")?.strip_suffix(')')?;
        let minimal = !max.is_empty()
            && max.bytes().all(|b| b.is_ascii_digit())
            && (max == "0" || !max.starts_with('0'));
        minimal.then(|| max.parse().ok())?
    }
}

/// A Secret's authority (TLS-5, TLS-8): an exclusive packet-key import, an
/// exclusive sealed AEAD nonce, or a set of uses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SecretPolicy {
    Import(ImportUse),
    /// `nonce(<alg>)`: the secret is the `Sealed` nonce of the AEAD sink with
    /// `<alg>`, and nothing else (TLS-5, sealed nonces).
    Nonce(AeadAlg),
    Uses {
        send: Arc<[Pattern]>,
        /// The `mtls_client_id` patterns: the servers `tls.connect_presenting`
        /// may show this key to as the client's identity (TLS-1).
        client: Arc<[Pattern]>,
        uses: SecretUse,
        /// The most bytes a secret under `redact(<max bytes>)` holds, and 0
        /// without that use. Every charge and step of a redactor follows it,
        /// never the secret's own length.
        redact: u64,
    },
}

impl Default for SecretPolicy {
    fn default() -> Self {
        Self::Uses {
            send: Arc::from([]),
            client: Arc::from([]),
            uses: SecretUse::default(),
            redact: 0,
        }
    }
}

/// A use's pattern list, `<word>(<patterns>)`: no bare `*` (TLS-5).
fn pattern_use(token: &str, word: &str) -> Option<Option<Box<[Pattern]>>> {
    let Some(patterns) = token
        .strip_prefix(word)
        .and_then(|t| t.strip_prefix('('))
        .and_then(|t| t.strip_suffix(')'))
    else {
        return Some(None);
    };
    let patterns = Pattern::parse_list(patterns)?;
    (!patterns.contains(&Pattern::Any)).then_some(Some(patterns))
}

impl SecretPolicy {
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(import) = ImportUse::parse(text) {
            return Some(Self::Import(import));
        }
        if let Some(alg) = text
            .strip_prefix("nonce(")
            .and_then(|t| t.strip_suffix(')'))
            .and_then(AeadAlg::from_name)
        {
            return Some(Self::Nonce(alg));
        }
        let mut send: Option<Box<[Pattern]>> = None;
        let mut client: Option<Box<[Pattern]>> = None;
        let mut uses = SecretUse::default();
        let mut redact = 0;
        for token in text.split(' ') {
            if let Some(patterns) = pattern_use(token, "tls_send")? {
                if send.replace(patterns).is_some() {
                    return None;
                }
            } else if let Some(patterns) = pattern_use(token, "mtls_client_id")? {
                if client.replace(patterns).is_some() {
                    return None;
                }
            } else if let Some(max) = SecretUse::redact_class(token) {
                if uses.permits(SecretUse::REDACT) {
                    return None;
                }
                uses.0 |= SecretUse::REDACT.0;
                redact = max;
            } else {
                let word = SecretUse::word(token)?;
                // Reject duplicate permissions and a second AEAD construction.
                if uses.0 & word.0 != 0
                    || (uses.0 & SecretUse::AEAD.0 != 0 && word.0 & SecretUse::AEAD.0 != 0)
                {
                    return None;
                }
                uses.0 |= word.0;
            }
        }
        let send: Arc<[Pattern]> = send.map_or_else(|| Arc::from([]), Into::into);
        let client: Arc<[Pattern]> = client.map_or_else(|| Arc::from([]), Into::into);
        // A seed, TLS PSK, ticket key or HSE1 recipient key belongs to one
        // algorithm and purpose.
        if uses.0 & SecretUse::EXCLUSIVE.0 != 0
            && (!send.is_empty() || !client.is_empty() || uses.0.count_ones() > 1)
        {
            return None;
        }
        (!send.is_empty() || !client.is_empty() || !uses.is_empty()).then_some(Self::Uses {
            send,
            client,
            uses,
            redact,
        })
    }

    /// The length class of `redact(<max bytes>)`, when the policy permits
    /// redaction.
    pub fn redact(&self) -> Option<u64> {
        match self {
            Self::Uses { uses, redact, .. } if uses.permits(SecretUse::REDACT) => Some(*redact),
            _ => None,
        }
    }

    /// The one length a secret under this policy holds: 32 bytes for a
    /// `tls_ticket` key and 64 for a `store_restore` seed `d ‖ z` (TLS-5).
    pub fn exact_len(&self) -> Option<u64> {
        let uses = self.uses();
        if uses.permits(SecretUse::TLS_TICKET) {
            Some(32)
        } else if uses.permits(SecretUse::STORE_RESTORE) {
            Some(64)
        } else {
            None
        }
    }

    /// Whether a secret of `len` bytes may take this policy: one with an
    /// exact length holds exactly it, and one that permits redaction holds
    /// at most its class.
    pub fn fits(&self, len: u64) -> bool {
        self.exact_len().is_none_or(|exact| len == exact)
            && self.redact().is_none_or(|max| len <= max)
    }

    /// The import this policy authorises: its one import use, alone.
    pub fn import(&self) -> Option<ImportUse> {
        match self {
            Self::Import(import) => Some(*import),
            Self::Nonce(_) | Self::Uses { .. } => None,
        }
    }

    /// The algorithm whose sealed nonce this policy is: its one `nonce` use, alone.
    pub fn nonce(&self) -> Option<AeadAlg> {
        match self {
            Self::Nonce(alg) => Some(*alg),
            Self::Import(_) | Self::Uses { .. } => None,
        }
    }

    /// The `tls_send` patterns (TLS-3 syntax).
    pub fn send(&self) -> &[Pattern] {
        match self {
            Self::Import(_) | Self::Nonce(_) => &[],
            Self::Uses { send, .. } => send,
        }
    }

    /// The `mtls_client_id` patterns (TLS-3 syntax).
    pub fn client(&self) -> &[Pattern] {
        match self {
            Self::Import(_) | Self::Nonce(_) => &[],
            Self::Uses { client, .. } => client,
        }
    }

    /// TLS-5's `pattern_bytes`: what a designation pays for its pattern lists.
    pub fn pattern_bytes(&self) -> u64 {
        Pattern::list_bytes(self.send()) + Pattern::list_bytes(self.client())
    }

    pub fn shared_send(&self) -> Arc<[Pattern]> {
        match self {
            Self::Import(_) | Self::Nonce(_) => Arc::from([]),
            Self::Uses { send, .. } => Arc::clone(send),
        }
    }

    pub fn uses(&self) -> SecretUse {
        match self {
            Self::Import(_) | Self::Nonce(_) => SecretUse::default(),
            Self::Uses { uses, .. } => *uses,
        }
    }

    /// The policy that sends to `name` alone, with no other use: a Secret
    /// whose policy covers a stream's verified name, narrowed to it (TLS-5,
    /// virtual streams).
    pub fn exactly(name: &Name) -> Self {
        Self::Uses {
            send: Arc::from([Pattern::Exact(name.clone())]),
            client: Arc::from([]),
            uses: SecretUse::default(),
            redact: 0,
        }
    }

    /// The requested policy of a derived key, given the parent use for the sink.
    pub fn derived(&self, needed: SecretUse, requested: &str) -> Option<Self> {
        if !self.uses().permits(needed) {
            return None;
        }
        let child = Self::agreed(requested)?;
        let uses = child.uses();
        (needed != SecretUse::DIGEST
            || (!uses.permits(SecretUse::DIGEST) && !uses.permits(SecretUse::KDF)))
        .then_some(child)
    }

    /// The requested policy of `secret.agree`'s Secret, which may hold what a
    /// derived key may: mac, kdf, digest and aead uses, and no `tls_send` or
    /// `mtls_client_id`.
    pub fn agreed(requested: &str) -> Option<Self> {
        let child = Self::parse(requested)?;
        let Self::Uses {
            send, client, uses, ..
        } = &child
        else {
            return None;
        };
        let allowed = SecretUse(
            SecretUse::MAC.0 | SecretUse::KDF.0 | SecretUse::DIGEST.0 | SecretUse::AEAD.0,
        );
        (send.is_empty() && client.is_empty() && allowed.permits(*uses)).then_some(child)
    }

    /// The requested policy of `secret.derive_base64`'s child: only `tls_send`
    /// and `redact`, sending no further than this one. The child is this
    /// secret in another spelling, `affixes` bytes of prefix and suffix
    /// around it in padded Base64, so its class must cover the longest
    /// spelling this one's class allows, `4 * ceil((affixes + max) / 3)`.
    pub fn encoded(&self, requested: &str, affixes: u64) -> Option<Self> {
        let child = Self::parse(requested)?;
        let Self::Uses {
            send,
            client,
            uses,
            redact,
        } = &child
        else {
            return None;
        };
        let covered = match self.redact() {
            _ if !uses.permits(SecretUse::REDACT) => true,
            Some(max) => affixes
                .checked_add(max)
                .and_then(|plain| plain.div_ceil(3).checked_mul(4))
                .is_some_and(|longest| longest <= *redact),
            None => false,
        };
        let sends_within = send
            .iter()
            .all(|p| self.send().iter().any(|q| p.is_subset_of(q)));
        (SecretUse::REDACT.permits(*uses) && client.is_empty() && covered && sends_within)
            .then_some(child)
    }

    /// `secret.sign_key`'s and `sign_key_from_seed`'s policy (TLS-8): its uses
    /// are exactly `{sign(<alg>)}`, or for Ed25519 and P-256 also
    /// `{sign(<alg>), tls_serve}`, in any order.
    pub fn sign_generation(alg: crate::key_wrap::SignAlg, text: &[u8]) -> Option<Self> {
        let policy = Self::parse(std::str::from_utf8(text).ok()?)?;
        use crate::key_wrap::SignAlg;
        // TLS-9 serves Ed25519 and P-256 keys only.
        let serves = matches!(alg, SignAlg::Ed25519 | SignAlg::P256);
        let serving = SecretUse(alg.needed().0 | SecretUse::TLS_SERVE.0);
        (policy.send().is_empty()
            && policy.client().is_empty()
            && (policy.uses() == alg.needed() || serves && policy.uses() == serving))
            .then_some(policy)
    }

    pub fn intersect(&self, requested: &Self) -> Option<Self> {
        match (self, requested) {
            (Self::Import(a), Self::Import(b)) if a == b => Some(Self::Import(*a)),
            (Self::Nonce(a), Self::Nonce(b)) if a == b => Some(Self::Nonce(*a)),
            (
                Self::Uses {
                    send,
                    client,
                    uses,
                    redact,
                },
                Self::Uses {
                    send: other,
                    client: other_client,
                    uses: requested,
                    redact: class,
                },
            ) => {
                let send = Pattern::intersection(send, other);
                let client = Pattern::intersection(client, other_client);
                let mut uses = SecretUse(uses.0 & requested.0);
                // A class is kept exactly or not at all, as `sign(<alg>)` is:
                // a narrower class would tell whether the secret fits it.
                if redact != class {
                    uses.0 &= !SecretUse::REDACT.0;
                }
                let redact = self.redact().filter(|_| uses.permits(SecretUse::REDACT));
                (!send.is_empty() || !client.is_empty() || !uses.is_empty()).then(|| Self::Uses {
                    send: send.into(),
                    client: client.into(),
                    uses,
                    redact: redact.unwrap_or(0),
                })
            }
            _ => None,
        }
    }

    /// Whether every name and use this policy permits, `bound` permits too.
    pub fn within(&self, bound: &Self) -> bool {
        match self {
            Self::Import(import) => bound.import() == Some(*import),
            Self::Nonce(alg) => bound.nonce() == Some(*alg),
            Self::Uses {
                send, client, uses, ..
            } => {
                let inside = |mine: &[Pattern], theirs: &[Pattern]| {
                    mine.iter()
                        .all(|p| theirs.iter().any(|q| p.is_subset_of(q)))
                };
                bound.uses().permits(*uses)
                    && self.redact().is_none_or(|max| bound.redact() == Some(max))
                    && inside(send, bound.send())
                    && inside(client, bound.client())
            }
        }
    }

    pub fn text(&self) -> String {
        let (patterns, uses) = match self {
            Self::Import(import) => return import.text(),
            Self::Nonce(alg) => return format!("nonce({})", alg.name()),
            Self::Uses { send, uses, .. } => (send, uses),
        };
        let mut words = Vec::new();
        if !patterns.is_empty() {
            words.push(format!("tls_send({})", Pattern::list_text(patterns)));
        }
        let mut left = uses.0;
        for (word, u) in SecretUse::WORDS {
            if left & u.0 == u.0 {
                words.push(match self.redact() {
                    Some(max) if u == SecretUse::REDACT => format!("redact({max})"),
                    _ => word.to_owned(),
                });
                left &= !u.0;
            }
        }
        if !self.client().is_empty() {
            words.push(format!(
                "mtls_client_id({})",
                Pattern::list_text(self.client())
            ));
        }
        words.join(" ")
    }

    /// The CLI's policy text: canonical, or `to <patterns>` (one token) for
    /// `tls_send(<patterns>)`, then any other uses.
    pub(crate) fn cli(text: &str) -> Option<Self> {
        match text.strip_prefix("to ") {
            Some(rest) => {
                let (patterns, more) = rest
                    .split_once(' ')
                    .map_or((rest, None), |(p, m)| (p, Some(m)));
                let canonical = format!("tls_send({patterns})");
                Self::parse(&more.map_or(canonical.clone(), |m| format!("{canonical} {m}")))
            }
            None => Self::parse(text),
        }
    }
}

impl std::fmt::Display for SecretPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

impl serde::Serialize for SecretPolicy {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

/// A validated non-empty entry parameter name.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Parameter(String);

impl Parameter {
    pub fn new(name: &str) -> Option<Self> {
        (!name.is_empty()).then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Parameter {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for Parameter {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::fmt::Display for Parameter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for Parameter {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Parameter {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<String> for Parameter {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl serde::Serialize for Parameter {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// The public part of a Secret grant, shared by startup and the tape header.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct SecretGrant {
    parameter: Parameter,
    source: SecretSource,
    policy: SecretPolicy,
}

/// A dotenv name validated by the same rule used for assignment keys.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotenvField(String);

impl DotenvField {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn valid(name: &[u8]) -> bool {
        matches!(name.first(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
            && name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    }

    /// Borrow the one nonempty value only after validating the entire file.
    pub fn select<'a>(&self, file: &'a [u8]) -> Option<&'a [u8]> {
        let mut selected = None;
        for row in file.split_inclusive(|&b| b == b'\n') {
            let line = match row.strip_suffix(b"\n") {
                Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
                None => row,
            };
            if line.contains(&0) || line.contains(&b'\r') {
                return None;
            }
            let first = line.iter().find(|&&b| !matches!(b, b' ' | b'\t'));
            if matches!(first, None | Some(b'#')) {
                continue;
            }
            let equal = line.iter().position(|&b| b == b'=')?;
            let name = &line[..equal];
            if !Self::valid(name) {
                return None;
            }
            let mut value = &line[equal + 1..];
            if let [quote @ (b'\'' | b'"'), rest @ ..] = value {
                value = rest.strip_suffix(std::slice::from_ref(quote))?;
                if value.contains(quote) {
                    return None;
                }
            }
            if name == self.0.as_bytes() && (value.is_empty() || selected.replace(value).is_some())
            {
                return None;
            }
        }
        selected
    }
}

#[derive(Debug)]
pub enum SecretGrantError {
    Syntax,
    Source(String),
}

impl std::fmt::Display for SecretGrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax => f.write_str(SecretGrant::SYNTAX),
            Self::Source(source) => write!(f, "SecretSource({source:?})"),
        }
    }
}

impl std::error::Error for SecretGrantError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SecretSource {
    Sealed(String),
    Env(String),
    File(String),
    Dotenv { path: String, field: DotenvField },
}

impl SecretSource {
    pub fn valid_sealed_name(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 255
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    }

    pub fn parse(source: &str) -> Option<Self> {
        let (kind, value) = source.split_once(':')?;
        if value.is_empty() || value.contains('\0') {
            return None;
        }
        match kind {
            "sealed" if Self::valid_sealed_name(value) => Some(Self::Sealed(value.to_owned())),
            "env" if !value.contains('=') => Some(Self::Env(value.to_owned())),
            "file" => Some(Self::File(value.to_owned())),
            "dotenv" => {
                let (path, name) = value.rsplit_once('#')?;
                (!path.is_empty() && DotenvField::valid(name.as_bytes())).then(|| Self::Dotenv {
                    path: path.to_owned(),
                    field: DotenvField(name.to_owned()),
                })
            }
            _ => None,
        }
    }

    /// The canonical text spelling of this source.
    pub fn text(&self) -> String {
        match self {
            Self::Sealed(name) => format!("sealed:{name}"),
            Self::Env(name) => format!("env:{name}"),
            Self::File(path) => format!("file:{path}"),
            Self::Dotenv { path, field } => format!("dotenv:{path}#{}", field.as_str()),
        }
    }
}

impl std::fmt::Display for SecretSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

impl serde::Serialize for SecretSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

impl SecretGrant {
    pub const SYNTAX: &str = "expected --grant 'Secret:<parameter>=env:VAR|file:PATH|dotenv:PATH#NAME|sealed:NAME <uses>', <uses> being tls_send(<patterns>), tls_serve, tls_ticket, store_restore, mac, verify, kdf, digest, sign(<alg>), aead(<alg>), open(<alg>), nonce(<alg>), wrap, redact(<max bytes>), tls_psk(sha256|sha384), srtp_import(<dir>), traffic_import(<dir>), quic_early_import(<dir>), sframe_import(receive|send,<kid>,<bits>) or mtls_client_id(<patterns>) separated by spaces, with 'to <patterns>' for tls_send(<patterns>)";

    pub fn parameter(&self) -> &str {
        self.parameter.as_str()
    }

    pub fn source(&self) -> &SecretSource {
        &self.source
    }

    pub fn policy(&self) -> &SecretPolicy {
        &self.policy
    }

    /// Replace a `file:` source's path with a validated non-empty, NUL-free path.
    pub fn set_file_path(&mut self, path: String) -> bool {
        if path.is_empty() || path.contains('\0') {
            return false;
        }
        if let SecretSource::File(current) = &mut self.source {
            *current = path;
            true
        } else {
            false
        }
    }

    /// `round_up_8(pattern_bytes + len + 32)` (TLS-5).
    pub fn logical_size(pattern_bytes: u64, len: u64) -> Option<u64> {
        pattern_bytes
            .checked_add(len)?
            .checked_add(39)
            .map(|n| n & !7)
    }

    /// `Secret:<parameter>=<source> <policy>`: the policy is the longest
    /// space-separated suffix that parses, so a file path may hold spaces.
    pub fn parse(spec: &str) -> Result<Self, SecretGrantError> {
        let (parameter, value) = spec
            .strip_prefix("Secret:")
            .and_then(|rest| rest.split_once('='))
            .ok_or(SecretGrantError::Syntax)?;
        let (source, policy) = value
            .match_indices(' ')
            .find_map(|(at, _)| Some((&value[..at], SecretPolicy::cli(&value[at + 1..])?)))
            .ok_or(SecretGrantError::Syntax)?;
        Self::with_policy(parameter, source, policy)
    }

    pub fn new(parameter: &str, source: &str, policy: &str) -> Option<Self> {
        Self::with_policy(parameter, source, SecretPolicy::parse(policy)?).ok()
    }

    pub fn with_policy(
        parameter: &str,
        source: &str,
        policy: SecretPolicy,
    ) -> Result<Self, SecretGrantError> {
        let parameter = Parameter::new(parameter).ok_or(SecretGrantError::Syntax)?;
        let source = SecretSource::parse(source).ok_or_else(|| {
            if source.starts_with("dotenv:") {
                SecretGrantError::Source(source.to_owned())
            } else {
                SecretGrantError::Syntax
            }
        })?;
        Ok(Self {
            parameter,
            source,
            policy,
        })
    }
}

#[derive(Clone, Copy)]
pub enum HmacAlgorithm {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HmacAlgorithm {
    /// MEM-30's work row for one MAC with this algorithm.
    pub fn work(self) -> hirsel_core_ids::work_steps::Work {
        use hirsel_core_ids::work_steps::table;
        match self {
            Self::Sha1 => table::HMAC_SHA1,
            Self::Sha256 => table::HMAC_SHA256,
            Self::Sha384 | Self::Sha512 => table::HMAC_SHA512,
        }
    }

    /// The case of the guest's JwsMacAlg, or None for a word outside it.
    pub fn from_jws_case(case: u64) -> Option<Self> {
        match case {
            0 => Some(Self::Sha256),
            1 => Some(Self::Sha384),
            2 => Some(Self::Sha512),
            _ => None,
        }
    }

    fn algorithm(self) -> ring::hmac::Algorithm {
        match self {
            Self::Sha1 => ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => ring::hmac::HMAC_SHA256,
            Self::Sha384 => ring::hmac::HMAC_SHA384,
            Self::Sha512 => ring::hmac::HMAC_SHA512,
        }
    }

    pub fn tag_len(self) -> usize {
        self.algorithm().digest_algorithm().output_len()
    }

    pub fn sign(self, key: &[u8], data: &[u8]) -> ring::hmac::Tag {
        let key = Wiped::new(ring::hmac::Key::new(self.algorithm(), key));
        ring::hmac::sign(key.get(), data)
    }

    pub fn verify(self, key: &[u8], data: &[u8], tag: &[u8]) -> bool {
        if tag.len() != self.tag_len() {
            return false;
        }
        let key = Wiped::new(ring::hmac::Key::new(self.algorithm(), key));
        ring::hmac::verify(key.get(), data, tag).is_ok()
    }
}

pub fn derive_hmac_sha256(key: &[u8], prefix: &[u8], data: &[u8]) -> zeroize::Zeroizing<Vec<u8>> {
    // RFC 2104 hashes a key longer than one block before using it in HMAC.
    // Hash the two slices separately so the full prefixed key needs no allocation.
    const BLOCK: usize = 64;
    let key = Wiped::new(
        if prefix.len() <= BLOCK && key.len() <= BLOCK - prefix.len() {
            let mut combined = zeroize::Zeroizing::new([0; BLOCK]);
            combined[..prefix.len()].copy_from_slice(prefix);
            combined[prefix.len()..prefix.len() + key.len()].copy_from_slice(key);
            ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                &combined[..prefix.len() + key.len()],
            )
        } else {
            let digest = sha256_wiped(|update| {
                update(prefix);
                update(key);
            });
            ring::hmac::Key::new(ring::hmac::HMAC_SHA256, digest.as_ref())
        },
    );
    let tag = Wiped::new(ring::hmac::sign(key.get(), data));
    zeroize::Zeroizing::new(tag.get().as_ref().to_vec())
}

#[cfg(test)]
mod tests;
