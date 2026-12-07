//! NET-6 authority and NET-7 ownership, shared by both execution engines.
#[cfg(test)]
use hirsel_test_platform::loopback;
#[cfg(test)]
hirsel_guard::install!(secret_aead::FreedScan: secret_aead::FreedScan);

use std::net::IpAddr;

pub mod agreement_registry;
mod env;
pub mod exec;
mod host;
pub mod own_address;
pub mod udp;
pub use env::{EnvPatterns, EnvSnapshot, TEST_PROPERTY_CORPUS, TEST_SIM_SEED, toolchain_name};
pub use hirsel_resolver as resolver;
pub use hirsel_resolver::{Name, Pattern, ResolveRule, StsSource, pool};
pub use host::darwin_spawn;
pub use host::ingress;
pub use host::unix;

/// The public grant spelling, also used in configuration diagnostics.
pub const RULE_SYNTAX: &str = "Net=<Connect|Listen|UdpBind|UdpSend> <prefix>/<len> <lo>-<hi>[ public][;<rule>] or Net=Tls <names> <lo>-<hi> <System|Roots=sha256:<hex>> or Net=TlsClient <names> <lo>-<hi> Roots=sha256:<hex> or Net=Resolve <names> or Net=UnixRoot <label> <absolute-path|.>;<UnixConnect|UnixListen|UnixBind|UnixSend> <label> <path>";

/// Address rule tags in grant rows and tape headers. Tags 2 through 5
/// identify other kinds of Net rules and are separate from Core variants.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressDirection {
    Connect = 0,
    Listen = 1,
    UdpBind = 6,
    UdpSend = 7,
}

impl AddressDirection {
    pub const ALL: [Self; 4] = [Self::Connect, Self::Listen, Self::UdpBind, Self::UdpSend];

    pub fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Connect),
            1 => Some(Self::Listen),
            6 => Some(Self::UdpBind),
            7 => Some(Self::UdpSend),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Connect => "Connect",
            Self::Listen => "Listen",
            Self::UdpBind => "UdpBind",
            Self::UdpSend => "UdpSend",
        }
    }

    fn is_bind(self) -> bool {
        matches!(self, Self::Listen | Self::UdpBind)
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressFamily {
    V4 = 0,
    V6 = 1,
}

impl AddressFamily {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::V4),
            1 => Some(Self::V6),
            _ => None,
        }
    }

    fn width(self) -> u8 {
        match self {
            Self::V4 => 32,
            Self::V6 => 128,
        }
    }
}

/// A rule's reach (NET-18), in Core case order.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Reach {
    Any = 0,
    /// Only public addresses. Available on connect rules.
    Public = 1,
}

impl Reach {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Any),
            1 => Some(Self::Public),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(into = "RuleRow")]
pub struct Rule {
    dir: AddressDirection,
    family: AddressFamily,
    hi: u64,
    lo: u64,
    bits: u8,
    reach: Reach,
    first: u16,
    last: u16,
}

/// Address fields of a launch row, also used by the tape codec.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
#[serde(rename = "Rule")]
pub struct RuleRow {
    pub dir: u8,
    pub family: u8,
    pub hi: u64,
    pub lo: u64,
    pub bits: u8,
    pub reach: u8,
    pub first: u16,
    pub last: u16,
}

impl RuleRow {
    pub fn decode(self) -> Option<Rule> {
        Rule {
            dir: AddressDirection::from_tag(self.dir)?,
            family: AddressFamily::from_tag(self.family)?,
            hi: self.hi,
            lo: self.lo,
            bits: self.bits,
            reach: Reach::from_tag(self.reach)?,
            first: self.first,
            last: self.last,
        }
        .checked()
        .ok()
    }
}

impl From<Rule> for RuleRow {
    fn from(rule: Rule) -> Self {
        Self {
            dir: rule.dir as u8,
            family: rule.family as u8,
            hi: rule.hi,
            lo: rule.lo,
            bits: rule.bits,
            reach: rule.reach as u8,
            first: rule.first,
            last: rule.last,
        }
    }
}

impl Rule {
    /// Decode a Core rule, whose direction case order differs from the launch row tags.
    pub fn from_core(mut row: RuleRow) -> Option<Self> {
        row.dir = match row.dir {
            0 | 1 => row.dir,
            2 | 3 => row.dir + 4,
            _ => return None,
        };
        row.decode()
    }

    pub fn direction(self) -> AddressDirection {
        self.dir
    }

    fn prefix(self) -> u128 {
        (u128::from(self.hi) << 64) | u128::from(self.lo)
    }
    fn mask(self) -> u128 {
        if self.bits == 0 {
            0
        } else {
            u128::MAX << (self.family.width() - self.bits)
        }
    }

    fn reaches_public(self) -> bool {
        class::covers_public(self.family as u8, self.prefix(), self.bits)
    }

    fn checked(self) -> Result<Self, &'static str> {
        if self.bits > self.family.width()
            || (self.family == AddressFamily::V4 && (self.hi != 0 || self.lo > u64::from(u32::MAX)))
            || self.prefix() & !self.mask() != 0
            || self.first > self.last
        {
            return Err("invalid address prefix or port range");
        }
        if self.prefix() == 0 && self.bits != 0 {
            return Err(match self.family {
                AddressFamily::V4 => "spell the wildcard as 0.0.0.0/0",
                AddressFamily::V6 => "spell the wildcard as ::/0",
            });
        }
        if self.family == AddressFamily::V6
            && ((self.hi == 0 && self.lo >> 32 == 0xffff) || self.hi >> 54 == 0x3fa)
        {
            return Err("mapped or unscoped link-local IPv6 addresses are denied");
        }
        if self.dir == AddressDirection::UdpSend
            && self.family == AddressFamily::V4
            && self.lo == u64::from(u32::MAX)
        {
            return Err("UDP sends to the limited broadcast address are denied");
        }
        if self.dir.is_bind() && self.last == 0 {
            return Err("port 0 needs a nonzero port in the grant");
        }
        if self.reach == Reach::Public
            && (self.dir != AddressDirection::Connect || !self.reaches_public())
        {
            return Err("public requires a Connect rule covering a public address");
        }
        Ok(self)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        if self.dir != other.dir || self.family != other.family {
            return None;
        }
        let (short, long) = if self.bits <= other.bits {
            (self, other)
        } else {
            (other, self)
        };
        if long.prefix() & short.mask() != short.prefix() {
            return None;
        }
        let first = self.first.max(other.first);
        let last = self.last.min(other.last);
        let rule = Self {
            first,
            last,
            reach: self.reach.max(other.reach),
            ..long
        };
        // A public-only intersection that covers no public address reaches nothing.
        rule.checked().ok()
    }
    pub fn permits(self, dir: AddressDirection, family: u8, hi: u64, lo: u64, port: u16) -> bool {
        self.covers_address(dir, family, hi, lo)
            && (self.reach == Reach::Any || class::class_of(family, hi, lo) == AddressClass::Public)
            && self.ports_permit(port)
    }

    fn ports_permit(self, port: u16) -> bool {
        if self.dir.is_bind() && port == 0 {
            self.last != 0
        } else {
            (self.first..=self.last).contains(&port)
        }
    }

    fn covers_address(self, dir: AddressDirection, family: u8, hi: u64, lo: u64) -> bool {
        if self.dir != dir || self.family as u8 != family {
            return false;
        }
        let ip = (u128::from(hi) << 64) | u128::from(lo);
        if family == 1 && ((hi == 0 && lo >> 32 == 0xffff) || hi >> 54 == 0x3fa) {
            return false;
        }
        if ip == 0 && (!dir.is_bind() || self.bits != 0) {
            return false;
        }
        if dir == AddressDirection::UdpSend && family == 0 && ip == u128::from(u32::MAX) {
            return false;
        }
        ip & self.mask() == self.prefix()
    }
    pub fn parse(text: &str) -> Result<Self, String> {
        let error = || format!("expected --grant {RULE_SYNTAX}: {text}");
        let mut parts: Vec<_> = text.split_whitespace().collect();
        // NET-18: `public` is an optional last word, valid only on `Connect`.
        let reach = if parts.len() == 4 && parts[3] == "public" {
            parts.pop();
            Reach::Public
        } else {
            Reach::Any
        };
        if parts.len() != 3 {
            return Err(error());
        }
        let dir = AddressDirection::ALL
            .into_iter()
            .find(|direction| direction.word() == parts[0])
            .ok_or_else(error)?;
        let (first, last) = parts[2].split_once('-').ok_or_else(error)?;
        Self::from_cidr(
            dir,
            parts[1],
            first.parse().map_err(|_| error())?,
            last.parse().map_err(|_| error())?,
            reach,
        )
    }

    pub fn from_cidr(
        dir: AddressDirection,
        cidr: &str,
        first: u16,
        last: u16,
        reach: Reach,
    ) -> Result<Self, String> {
        let error = |why: &str| {
            let suffix = if reach == Reach::Public {
                " public"
            } else {
                ""
            };
            format!(
                "invalid Net rule `{} {cidr} {first}-{last}{suffix}`: {why}",
                dir.word()
            )
        };
        let (prefix, bits) = cidr
            .split_once('/')
            .ok_or_else(|| error("expected a CIDR prefix"))?;
        let (family, hi, lo) = match prefix
            .parse::<IpAddr>()
            .map_err(|_| error("invalid IP address"))?
        {
            IpAddr::V4(ip) => (AddressFamily::V4, 0, u64::from(u32::from(ip))),
            IpAddr::V6(ip) => {
                let n = u128::from(ip);
                (AddressFamily::V6, (n >> 64) as u64, n as u64)
            }
        };
        let rule = Self {
            dir,
            family,
            hi,
            lo,
            bits: bits.parse().map_err(|_| error("invalid prefix length"))?,
            reach,
            first,
            last,
        };
        rule.checked().map_err(error)
    }
}

/// Whether a refused connect was refused only by NET-18's part 1: some rule
/// covers its address and port, and each that does is public-only. Counted as
/// `net.denials(n).not_public`. NET-6's own refusals (an IPv4-mapped address, an
/// unscoped `fe80::/10`, the unspecified address) are covered by no rule.
pub fn not_public(
    rules: impl Iterator<Item = Rule>,
    dir: AddressDirection,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
) -> bool {
    class::class_of(family, hi, lo) != AddressClass::Public
        && rules
            .into_iter()
            .any(|rule| rule.covers_address(dir, family, hi, lo) && rule.ports_permit(port))
}

/// NET-18 part 2's marking: a connect the preflight permitted is public-only
/// when no `Any` rule covers its address and port, so only `Public` rules do.
pub fn public_only(
    mut rules: impl Iterator<Item = Rule>,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
) -> bool {
    let dir = AddressDirection::Connect;
    !rules.any(|rule| rule.reach == Reach::Any && rule.permits(dir, family, hi, lo, port))
}

/// The `IoError` code that marks a connect refused by NET-18's part 2 (an
/// address the host holds) with `Denied` (tag 1). The program sees `Denied`;
/// the caller counts the code as `own_address`, so a replay counts it again.
pub const OWN_ADDRESS: u32 = 1;

pub fn address_denial(
    mut rules: impl Iterator<Item = Rule>,
    dir: AddressDirection,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
) -> Option<u8> {
    (!rules.any(|rule| rule.permits(dir, family, hi, lo, port))).then_some(1)
}

pub fn listen_ports(rules: impl Iterator<Item = Rule>, family: u8, hi: u64, lo: u64) -> BindPorts {
    BindPorts::from_ranges(
        rules
            .filter(|r| r.covers_address(AddressDirection::Listen, family, hi, lo))
            .map(|r| (r.first, r.last)),
    )
}

mod bind_ports;
pub use bind_ports::BindPorts;

pub mod class;
pub use class::AddressClass;
mod ip;
pub mod marks;
pub use ip::{IP_RECORD_LEN, Ip, ip_record, ip_records};
mod grant;
mod launch_plan;
pub use grant::{GrantRule, NetGrant, RuleView, UnixDirection, UnixRule, valid_relative_path};
pub use launch_plan::{
    LaunchBinding, LaunchParameter, LaunchPlan, MaskedGrant, bound_cred_grants, bound_directories,
    bound_loader_pools, bound_secret_grants, derived_grant_mask, launch_rule_rows,
};
mod reactor;
pub mod ready;
pub use reactor::{
    Choice, Fallback, FileEntry, FileRequest, Here, LibraryInputSocket, Poller, RESERVED_UNIT,
    Reactor, ReactorPlan, SEND_ZC_ENV, SHARED_UNIT_SHIFT, SharedSent, SharedTaken, SlotPollers,
    SocketSend, SocketTransfer, Sockets, TerminalMaster, TxSlot, TxState, UdpBackend, UdpMember,
    UdpSettings, file_ring, imds_ttl_s, reactor, slot_pollers, slot_readiness_pollers, udp_backend,
    udp_settings,
};
static XSTATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn set_embedded_diagnostics() {
    let _ = XSTATS.set(false);
}

/// Whether the process opted into collecting reactor and scheduler diagnostics.
#[inline]
pub fn xstats_enabled() -> bool {
    *XSTATS.get_or_init(|| std::env::var_os("HIRSEL_XSTATS").is_some())
}

/// Kernel waits made by run reactors with `HIRSEL_XSTATS` set.
pub static EPOLL_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[inline]
fn note_poll_wait() {
    if xstats_enabled() {
        EPOLL_WAITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub mod mldsa65;
pub use mldsa65::verify_mldsa65;
mod signature;
pub use signature::{
    SignatureAlgorithm, verify_ed25519, verify_p256_asn1, verify_p256_fixed, verify_p384_asn1,
    verify_p384_fixed, verify_rsa_pkcs1_sha256, verify_rsa_pss_sha256, verify_signature,
};
mod split_mix;
pub use split_mix::SplitMix64;
pub mod argon2id;
pub mod scram;
pub mod tls;
mod tls_rule;
pub use tls_rule::{TlsRule, TlsTrust};
mod cred_grant;
pub mod host_envelope;
#[path = "host/hse1/mod.rs"]
pub mod hse1;
pub mod key_agreement;
pub mod key_wrap;
pub use cred_grant::{CredGrant, CredSource, credential_expiration_ns};
pub mod p256_key;
pub mod packet_aead;
pub mod packet_cipher;
pub mod packet_epoch;
pub mod packet_nonce;
pub mod packet_protection;
pub mod packet_schedule;
pub mod packet_sframe;
pub mod random_stream;
pub mod secret_aead;
mod secret_grant;
pub mod secret_kdf;
pub mod secret_redact;
pub mod secret_rights;
pub mod sha512;
pub mod sign_key;
pub mod srtp_cipher;
pub mod tls_kdf;
pub mod tls_ticket;
pub use secret_grant::{
    DotenvField, HmacAlgorithm, ImportKind, ImportRefusal, ImportSpend, ImportUse, Parameter,
    SecretGrant, SecretGrantError, SecretPolicy, SecretSource, SecretUse, SframeDirection,
    Spending, derive_hmac_sha256,
};

#[cfg(test)]
mod tests;
