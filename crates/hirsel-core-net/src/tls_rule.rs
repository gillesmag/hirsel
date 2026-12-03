//! TLS-3 verification names, pinned trust and rule intersection.

use std::net::IpAddr;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum Name {
    Ip(IpAddr),
    Dns(Box<str>),
}

impl Name {
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.strip_suffix('.').unwrap_or(name);
        if let Ok(ip) = name.parse() {
            return Some(Self::Ip(ip));
        }
        if name.len() > 253
            || !name.split('.').all(|label| {
                let bytes = label.as_bytes();
                bytes.len() <= 63
                    && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                    && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                    && bytes
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
            })
        {
            return None;
        }
        // Match rustls's DNS/IP distinction. The final label cannot look
        // like a decimal or hexadecimal IPv4 component.
        let name = name.to_ascii_lowercase();
        let suffix = name.rsplit('.').next().unwrap();
        if suffix.bytes().all(|b| b.is_ascii_digit())
            || suffix
                .strip_prefix("0x")
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        Some(Self::Dns(name.into_boxed_str()))
    }

    /// The name as TLS-3 prints it: a DNS name as normalised, an address in
    /// its canonical text form.
    pub fn text(&self) -> String {
        match self {
            Self::Dns(name) => name.to_string(),
            Self::Ip(ip) => ip.to_string(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum Pattern {
    Exact(Name),
    Wildcard(Box<str>),
    /// Every name (`*`, NET-18). Never a `tls_send` pattern (TLS-5).
    Any,
}

impl Pattern {
    pub fn parse_list(patterns: &str) -> Option<Box<[Self]>> {
        patterns.split(',').map(Self::parse).collect()
    }

    pub fn parse(pattern: &str) -> Option<Self> {
        if pattern == "*" {
            Some(Self::Any)
        } else if let Some(suffix) = pattern.strip_prefix("*.") {
            let Name::Dns(suffix) = Name::parse(suffix)? else {
                return None;
            };
            Some(Self::Wildcard(suffix))
        } else {
            Name::parse(pattern).map(Self::Exact)
        }
    }

    pub fn intersection(left: &[Self], right: &[Self]) -> Box<[Self]> {
        // A nonempty pairwise intersection always equals one of its inputs.
        // Visit each input pattern once so overlaps do not multiply storage.
        let covered = |pattern: &Pattern, rules: &[Pattern]| {
            rules.iter().any(|rule| pattern.is_subset_of(rule))
        };
        left.iter()
            .filter(|pattern| covered(pattern, right))
            .chain(
                right
                    .iter()
                    .filter(|pattern| covered(pattern, left) && !left.contains(pattern)),
            )
            .cloned()
            .collect()
    }

    pub fn list_text(patterns: &[Self]) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        for pattern in patterns {
            if !text.is_empty() {
                text.push(',');
            }
            match pattern {
                Pattern::Exact(Name::Ip(ip)) => write!(text, "{ip}").unwrap(),
                Pattern::Exact(Name::Dns(name)) => text.push_str(name),
                Pattern::Wildcard(suffix) => {
                    text.push_str("*.");
                    text.push_str(suffix);
                }
                Pattern::Any => text.push('*'),
            }
        }
        text
    }

    pub fn list_bytes(patterns: &[Self]) -> u64 {
        patterns
            .iter()
            .map(|pattern| match pattern {
                Pattern::Exact(Name::Dns(name)) | Pattern::Wildcard(name) => name.len() as u64 + 32,
                Pattern::Exact(Name::Ip(_)) | Pattern::Any => 32,
            })
            .sum()
    }

    fn includes_suffix(name: &str, suffix: &str) -> bool {
        name.strip_suffix(suffix)
            .is_some_and(|before| before.ends_with('.'))
    }

    pub fn covers(&self, name: &Name) -> bool {
        match (self, name) {
            (Self::Any, _) => true,
            (Self::Exact(exact), name) => exact == name,
            (Self::Wildcard(suffix), Name::Dns(name)) => Self::includes_suffix(name, suffix),
            (Self::Wildcard(_), Name::Ip(_)) => false,
        }
    }

    pub(crate) fn is_subset_of(&self, other: &Self) -> bool {
        match (self, other) {
            (_, Self::Any) => true,
            (Self::Any, _) => false,
            (Self::Exact(name), pattern) => pattern.covers(name),
            (Self::Wildcard(a), Self::Wildcard(b)) => a == b || Self::includes_suffix(a, b),
            (Self::Wildcard(_), Self::Exact(_)) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub enum TlsTrust {
    System,
    Roots([u8; 32]),
    /// Whatever the caller pins: only a served Net's root holds it, since
    /// its server answers the handshake. No grant text can name it.
    Any,
}

impl TlsTrust {
    pub fn parse(trust: &str) -> Option<Self> {
        Self::parse_checked(trust).ok()
    }

    pub fn parse_checked(trust: &str) -> Result<Self, String> {
        if trust == "System" {
            return Ok(Self::System);
        }
        if trust.eq_ignore_ascii_case("system") {
            return Err(format!(
                "invalid TLS trust {trust:?}: trust is case-sensitive; use `System` (capital `S`) or `Roots=sha256:<64 hex chars>`"
            ));
        }
        let Some(digest) = trust.strip_prefix("Roots=sha256:") else {
            return Err(format!(
                "invalid TLS trust {trust:?}: expected `System` (case-sensitive) or `Roots=sha256:<64 hex chars>`"
            ));
        };
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "invalid TLS trust {trust:?}: `Roots=sha256:` requires exactly 64 hex characters"
            ));
        }
        let mut bytes = [0; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).map_err(|_| {
                format!(
                    "invalid TLS trust {trust:?}: `Roots=sha256:` requires exactly 64 hex characters"
                )
            })?;
        }
        Ok(Self::Roots(bytes))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct TlsRule {
    patterns: Box<[Pattern]>,
    first: u16,
    last: u16,
    trust: TlsTrust,
}

impl TlsRule {
    pub fn new(patterns: &str, first: u16, last: u16, trust: TlsTrust) -> Option<Self> {
        if first > last {
            return None;
        }
        Some(Self {
            patterns: Pattern::parse_list(patterns)?,
            first,
            last,
            trust,
        })
    }

    /// A `Tls` rule (TLS-3): which servers a client handshake may verify.
    pub fn parse(text: &str) -> Option<Self> {
        Self::parse_checked(text).ok()
    }

    /// Parse a `Tls` rule, returning a human-readable reason on failure.
    pub fn parse_checked(text: &str) -> Result<Self, String> {
        Self::parse_kind_checked(text, "Tls")
    }

    /// A `TlsClient` rule (TLS-9): which clients `accept_verified` may
    /// verify. Its trust is always a pinned bundle; `System` is refused.
    pub fn parse_client(text: &str) -> Option<Self> {
        Self::parse_client_checked(text).ok()
    }

    /// Parse a `TlsClient` rule, returning a human-readable reason on failure.
    pub fn parse_client_checked(text: &str) -> Result<Self, String> {
        let rule = Self::parse_kind_checked(text, "TlsClient")?;
        if !matches!(rule.trust, TlsTrust::Roots(_)) {
            return Err(
                "invalid TlsClient rule: client verification requires pinned `Roots=sha256:<64 hex chars>`, not `System`"
                    .into(),
            );
        }
        Ok(rule)
    }

    fn parse_kind_checked(text: &str, kind: &str) -> Result<Self, String> {
        let mut words = text.split_whitespace();
        let (Some(word), Some(patterns), Some(ports), Some(trust), None) = (
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
        ) else {
            return Err(format!(
                "invalid Net({kind}(...)) rule {text:?}: expected `<hosts> <first>-<last> <System|Roots=sha256:<64 hex chars>>` (for example `*.example.com 443-443 System`)"
            ));
        };
        if word != kind {
            return Err(format!(
                "invalid Net({kind}(...)) rule {text:?}: expected `{kind}` prefix"
            ));
        }
        let Some((first_text, last_text)) = ports.split_once('-') else {
            return Err(format!(
                "invalid Net({kind}(...)) port range {ports:?}: expected `<first>-<last>` (for example `443-443`)"
            ));
        };
        let (Ok(first), Ok(last)) = (first_text.parse::<u16>(), last_text.parse::<u16>()) else {
            return Err(format!(
                "invalid Net({kind}(...)) port range {ports:?}: ports must be integers in 0..=65535"
            ));
        };
        if first > last {
            return Err(format!(
                "invalid Net({kind}(...)) port range {ports:?}: start port {first} exceeds end port {last}"
            ));
        }
        let trust = TlsTrust::parse_checked(trust)
            .map_err(|detail| format!("Net({kind}(...)): {detail}"))?;
        let Some(patterns) = Pattern::parse_list(patterns) else {
            return Err(format!(
                "invalid Net({kind}(...)) host pattern {patterns:?}: expected comma-separated DNS names, wildcards (`*.example.com`), IP addresses, or `*`"
            ));
        };
        Ok(Self {
            patterns,
            first,
            last,
            trust,
        })
    }

    /// A served Net's root rule: every name, port and trust.
    pub fn served() -> Self {
        Self {
            patterns: Box::new([Pattern::Any]),
            first: 0,
            last: u16::MAX,
            trust: TlsTrust::Any,
        }
    }

    /// A rule as stored in a rule row: trust `Any` only as the served root
    /// wrote it.
    pub fn stored(patterns: &str, first: u16, last: u16, trust: TlsTrust) -> Option<Self> {
        if patterns == "*" && trust == TlsTrust::Any {
            return ((first, last) == (0, u16::MAX)).then(Self::served);
        }
        if trust == TlsTrust::Any {
            return None;
        }
        Self::new(patterns, first, last, trust)
    }

    /// Whether this is a served Net's root rule, which no grant may carry:
    /// its trust is `Any`, which no grant text can name.
    pub fn is_served(&self) -> bool {
        self.trust == TlsTrust::Any
    }

    pub fn permits(&self, name: &Name, port: u16, trust: TlsTrust) -> bool {
        (self.trust == trust || self.trust == TlsTrust::Any)
            && (self.first..=self.last).contains(&port)
            && self.patterns.iter().any(|pattern| pattern.covers(name))
    }

    /// Whether the rule's ports and trust hold `port` and `trust`, whatever
    /// the name: `accept_verified`'s check before issue (TLS-9).
    pub fn holds(&self, port: u16, trust: TlsTrust) -> bool {
        (self.trust == trust || self.trust == TlsTrust::Any)
            && (self.first..=self.last).contains(&port)
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let first = self.first.max(other.first);
        let last = self.last.min(other.last);
        let trust = match (self.trust, other.trust) {
            (TlsTrust::Any, trust) | (trust, TlsTrust::Any) => trust,
            (a, b) if a == b => a,
            _ => return None,
        };
        if first > last {
            return None;
        }
        let patterns = Pattern::intersection(&self.patterns, &other.patterns);
        (!patterns.is_empty()).then_some(Self {
            patterns,
            first,
            last,
            trust,
        })
    }
}

impl TlsRule {
    pub fn ports(&self) -> (u16, u16) {
        (self.first, self.last)
    }

    pub fn trust(&self) -> TlsTrust {
        self.trust
    }

    pub fn pattern_text(&self) -> String {
        Pattern::list_text(&self.patterns)
    }

    /// Accommodate the retained names as well as the fixed rule charge.
    pub fn pattern_bytes(&self) -> u64 {
        Pattern::list_bytes(&self.patterns)
    }
}

#[cfg(test)]
pub(crate) mod laws {
    use super::*;

    /// A TLS grant rule's owner predicate (the `net` decoder cohort,
    /// `ip::laws`). An accepted rule has one canonical text that reads back as
    /// the same rule, is its own intersection, and permits each name it lists.
    pub(crate) fn policy(bytes: &[u8]) -> Result<String, String> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Err("utf8".into());
        };
        let Some(rule) = TlsRule::parse(text) else {
            return Err("rule".into());
        };
        let trust = match rule.trust() {
            TlsTrust::System => "System".to_owned(),
            TlsTrust::Roots(digest) => {
                format!("Roots=sha256:{}", hirsel_core_ids::hex::encode(&digest))
            }
            TlsTrust::Any => panic!("grant text named the served trust"),
        };
        let (first, last) = rule.ports();
        let canonical = format!("Tls {} {first}-{last} {trust}", rule.pattern_text());
        assert_eq!(
            TlsRule::parse(&canonical).as_ref(),
            Some(&rule),
            "an accepted rule's text does not read back"
        );
        assert_eq!(rule.intersect(&rule).as_ref(), Some(&rule));
        for pattern in &rule.patterns {
            if let Pattern::Exact(name) = pattern {
                assert!(rule.permits(name, first, rule.trust()));
            }
        }
        Ok(canonical)
    }
}
