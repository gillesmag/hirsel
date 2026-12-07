use crate::{SecretPolicy, StsSource};
use std::net::{Ipv4Addr, SocketAddrV4};

/// The public part of a `Cred` grant (TLS-7): the `main` parameter it names,
/// its credential source and the canonical policy of every key fetched from it.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CredGrant {
    pub parameter: String,
    pub source: String,
    /// The canonical policy text.
    pub policy: String,
}

/// A credential source the runtime can contact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CredSource {
    Sealed(String),
    /// IMDSv2 at this address: `imds` is `169.254.169.254:80`.
    Imds(SocketAddrV4),
    /// STS `AssumeRoleWithWebIdentity`.
    Sts(StsSource),
}

impl CredSource {
    /// An STS endpoint named by DNS, which only the launcher's resolver answers.
    pub fn needs_resolver(&self) -> bool {
        matches!(self, Self::Sts(sts) if sts.needs_resolver())
    }

    pub fn parse(source: &str) -> Result<Self, &'static str> {
        if let Some(crate::SecretSource::Sealed(name)) = crate::SecretSource::parse(source) {
            return Ok(Self::Sealed(name.to_owned()));
        }
        if source == "imds" {
            return Ok(Self::Imds(SocketAddrV4::new(
                Ipv4Addr::new(169, 254, 169, 254),
                80,
            )));
        }
        if let Some(at) = source.strip_prefix("imds:") {
            let (ip, port) = at.rsplit_once(':').ok_or(CredGrant::SYNTAX)?;
            let ip: Ipv4Addr = ip.parse().map_err(|_| CredGrant::SYNTAX)?;
            let port: u16 = port.parse().map_err(|_| CredGrant::SYNTAX)?;
            // One spelling per address, so the grant record is canonical.
            if port == 0 || format!("{ip}:{port}") != at {
                return Err(CredGrant::SYNTAX);
            }
            return Ok(Self::Imds(SocketAddrV4::new(ip, port)));
        }
        StsSource::parse(source)
            .map(Self::Sts)
            .ok_or(CredGrant::SYNTAX)
    }
}

impl CredGrant {
    pub const SYNTAX: &str = "expected --grant 'Cred:<parameter>=<source> <uses>', <source> being sealed:NAME, imds, imds:<ipv4>:<port> or sts:<role-arn> [at:<name>:<port>] [roots:<pem-path>] file:<token-path>, and <uses> the policy of each fetched secret key in a Secret grant's spelling";

    /// `Cred:<parameter>=<source> <policy>`: the policy is the longest
    /// space-separated suffix that parses, as for a Secret grant.
    pub fn parse(spec: &str) -> Result<Self, &'static str> {
        let (parameter, value) = spec
            .strip_prefix("Cred:")
            .and_then(|rest| rest.split_once('='))
            .ok_or(Self::SYNTAX)?;
        let (source, policy) = value
            .match_indices(' ')
            .find_map(|(at, _)| Some((&value[..at], SecretPolicy::cli(&value[at + 1..])?)))
            .ok_or(Self::SYNTAX)?;
        Self::new(parameter, source, &policy.text())
    }

    pub fn new(parameter: &str, source: &str, policy: &str) -> Result<Self, &'static str> {
        if parameter.is_empty() {
            return Err(Self::SYNTAX);
        }
        CredSource::parse(source)?;
        let policy = SecretPolicy::parse(policy).ok_or(Self::SYNTAX)?;
        // A fetched key's length is not known at the grant, so no fetched key
        // takes a use that fixes its length (TLS-5).
        if policy.exact_len().is_some() {
            return Err(Self::SYNTAX);
        }
        Ok(Self {
            parameter: parameter.to_owned(),
            source: source.to_owned(),
            policy: policy.text(),
        })
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` as nanoseconds since the Unix epoch.
pub fn credential_expiration_ns(text: &[u8]) -> Option<u64> {
    let shape = b"dddd-dd-ddTdd:dd:ddZ";
    if text.len() != shape.len()
        || !text.iter().zip(shape).all(|(&b, &s)| {
            if s == b'd' {
                b.is_ascii_digit()
            } else {
                b == s
            }
        })
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| {
        text[r]
            .iter()
            .fold(0i64, |v, &d| v * 10 + i64::from(d - b'0'))
    };
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    let (hh, mm, ss) = (n(11..13), n(14..16), n(17..19));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    // Days from the civil date (H. Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hh * 3600 + mm * 60 + ss;
    u64::try_from(seconds)
        .ok()
        .and_then(|s| s.checked_mul(1_000_000_000))
}
