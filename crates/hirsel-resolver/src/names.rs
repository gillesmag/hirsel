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

    pub fn is_subset_of(&self, other: &Self) -> bool {
        match (self, other) {
            (_, Self::Any) => true,
            (Self::Any, _) => false,
            (Self::Exact(name), pattern) => pattern.covers(name),
            (Self::Wildcard(a), Self::Wildcard(b)) => a == b || Self::includes_suffix(a, b),
            (Self::Wildcard(_), Self::Exact(_)) => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ResolveRule(Box<[Pattern]>);

impl ResolveRule {
    pub fn new(patterns: &str) -> Option<Self> {
        Some(Self(Pattern::parse_list(patterns)?))
    }

    /// A served Net's root rule: every name.
    pub fn served() -> Self {
        Self(Box::new([Pattern::Any]))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("Resolve"), Some(patterns), None) => Self::new(patterns),
            _ => None,
        }
    }

    pub fn permits(&self, name: &Name) -> bool {
        self.0.iter().any(|pattern| pattern.covers(name))
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let patterns = Pattern::intersection(&self.0, &other.0);
        (!patterns.is_empty()).then_some(Self(patterns))
    }

    pub fn pattern_text(&self) -> String {
        Pattern::list_text(&self.0)
    }

    pub fn pattern_bytes(&self) -> u64 {
        Pattern::list_bytes(&self.0)
    }
}
