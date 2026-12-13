//! TLS-3 verification names, pinned trust and rule intersection.

use crate::{Name, Pattern};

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

    pub fn parse_checked(text: &str) -> Result<Self, String> {
        Self::parse_kind_checked(text, "Tls")
    }

    /// A `TlsClient` rule (TLS-9): which clients `accept_verified` may
    /// verify. Its trust is always a pinned bundle; `System` is refused.
    pub fn parse_client(text: &str) -> Option<Self> {
        Self::parse_client_checked(text).ok()
    }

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

    /// Whether the rule permits `name` at `port` under some trust: the check a link open
    /// makes before the caller picks its trust (HC-6).
    pub fn covers(&self, name: &Name, port: u16) -> bool {
        (self.first..=self.last).contains(&port)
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
