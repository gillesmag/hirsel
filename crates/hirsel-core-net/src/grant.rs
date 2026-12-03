use crate::{
    AddressDirection, AddressFamily, Name, Pattern, RULE_SYNTAX, Reach, Rule, RuleRow, TlsRule,
    TlsTrust,
};
use std::collections::BTreeMap;

/// The path grammar shared by Dir and Unix endpoints.
pub fn valid_relative_path(path: &[u8]) -> bool {
    !path.contains(&0)
        && path
            .split(|&byte| byte == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[repr(u8)]
pub enum UnixDirection {
    Connect,
    Listen,
    Bind,
    Send,
}

impl UnixDirection {
    pub const ALL: [Self; 4] = [Self::Connect, Self::Listen, Self::Bind, Self::Send];

    pub fn from_tag(tag: u8) -> Option<Self> {
        Self::ALL.get(usize::from(tag)).copied()
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Connect => "UnixConnect",
            Self::Listen => "UnixListen",
            Self::Bind => "UnixBind",
            Self::Send => "UnixSend",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct UnixRule {
    pub direction: UnixDirection,
    endpoint: Option<(String, String)>,
}

impl UnixRule {
    pub fn new(direction: UnixDirection, root: &str, path: &str) -> Option<Self> {
        if root.is_empty() || !valid_relative_path(path.as_bytes()) {
            return None;
        }
        Some(Self {
            direction,
            endpoint: Some((root.to_owned(), path.to_owned())),
        })
    }

    pub fn served(direction: UnixDirection) -> Self {
        Self {
            direction,
            endpoint: None,
        }
    }

    pub fn endpoint(&self) -> Option<(&str, &str)> {
        self.endpoint
            .as_ref()
            .map(|(root, path)| (root.as_str(), path.as_str()))
    }

    pub fn permits(&self, direction: UnixDirection, root: &str, path: &str) -> bool {
        self.direction == direction && self.endpoint().is_none_or(|addr| addr == (root, path))
    }

    fn intersect(&self, other: &Self) -> Option<Self> {
        if self.direction != other.direction {
            return None;
        }
        match (self.endpoint(), other.endpoint()) {
            (None, _) => Some(other.clone()),
            (_, None) => Some(self.clone()),
            (a, b) if a == b => Some(self.clone()),
            _ => None,
        }
    }
}

/// Root bindings are launch configuration. They have no rule or tape representation.
#[derive(Default)]
pub struct NetGrant {
    pub rules: Vec<GrantRule>,
    pub roots: BTreeMap<String, String>,
}

fn unix_root_path(path: &str) -> bool {
    (path == "." || path.starts_with('/')) && !path.contains('\0')
}

impl NetGrant {
    pub fn parse(rows: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, String> {
        let mut grant = Self::default();
        for row in rows {
            let text = row.as_ref();
            let mut words = text.split_whitespace();
            if words.next() == Some("UnixRoot") {
                let (Some(label), Some(path), None) = (words.next(), words.next(), words.next())
                else {
                    return Err(format!("expected --grant {RULE_SYNTAX}: {text}"));
                };
                grant
                    .add_root(label, path)
                    .map_err(|_| format!("expected --grant {RULE_SYNTAX}: {text}"))?;
            } else {
                grant.rules.push(GrantRule::parse(text)?);
            }
        }
        grant.check_roots()?;
        Ok(grant)
    }

    pub fn add_root(&mut self, label: &str, path: &str) -> Result<(), &'static str> {
        if label.is_empty()
            || label.contains('\0')
            || !unix_root_path(path)
            || self.roots.contains_key(label)
        {
            return Err("invalid or duplicate UnixRoot");
        }
        self.roots.insert(label.to_owned(), path.to_owned());
        Ok(())
    }

    pub fn check_roots(&self) -> Result<(), String> {
        for rule in &self.rules {
            if let GrantRule::Unix(rule) = rule
                && let Some((root, _)) = rule.endpoint()
                && !self.roots.contains_key(root)
            {
                return Err(format!(
                    "expected --grant {RULE_SYNTAX}: missing UnixRoot {root}"
                ));
            }
        }
        Ok(())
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

    fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("Resolve"), Some(patterns), None) => Self::new(patterns),
            _ => None,
        }
    }

    pub fn permits(&self, name: &Name) -> bool {
        self.0.iter().any(|pattern| pattern.covers(name))
    }

    fn intersect(&self, other: &Self) -> Option<Self> {
        let patterns = Pattern::intersection(&self.0, &other.0);
        (!patterns.is_empty()).then_some(Self(patterns))
    }

    pub fn pattern_text(&self) -> String {
        Pattern::list_text(&self.0)
    }
}

/// An immutable Net grant rule in the launcher and the runtime.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum GrantRule {
    Address(Rule),
    Tls(TlsRule),
    Resolve(ResolveRule),
    Unix(UnixRule),
    /// TLS-9: the clients `tls.accept_verified` may verify. Its trust is a
    /// pinned bundle, or `Any` at a served Net's root.
    TlsClient(TlsRule),
}

impl GrantRule {
    /// Address authority at the root of a served Net.
    fn served_addresses() -> impl Iterator<Item = Self> {
        AddressDirection::ALL.into_iter().flat_map(|direction| {
            [AddressFamily::V4, AddressFamily::V6]
                .into_iter()
                .map(move |family| {
                    Self::Address(Rule {
                        dir: direction,
                        family,
                        hi: 0,
                        lo: 0,
                        bits: 0,
                        reach: Reach::Any,
                        first: 0,
                        last: u16::MAX,
                    })
                })
        })
    }

    /// Every rule at the root of a served Net: each address direction and
    /// family, every TLS name, port and trust on both sides, every name to
    /// resolve and every Unix direction.
    pub fn served_root() -> impl Iterator<Item = Self> {
        Self::served_addresses()
            .chain([
                Self::Tls(TlsRule::served()),
                Self::TlsClient(TlsRule::served()),
                Self::Resolve(ResolveRule::served()),
            ])
            .chain(
                UnixDirection::ALL
                    .into_iter()
                    .map(|dir| Self::Unix(UnixRule::served(dir))),
            )
    }

    pub fn as_address(&self) -> Option<Rule> {
        match self {
            Self::Address(rule) => Some(*rule),
            _ => None,
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut words = text.split_whitespace();
        match words.next() {
            Some("Tls") => {
                return TlsRule::parse_checked(text)
                    .map(Self::Tls)
                    .map_err(|detail| format!("{detail}; expected --grant {RULE_SYNTAX}: {text}"));
            }
            Some("TlsClient") => {
                return TlsRule::parse_client_checked(text)
                    .map(Self::TlsClient)
                    .map_err(|detail| format!("{detail}; expected --grant {RULE_SYNTAX}: {text}"));
            }
            Some("Resolve") => ResolveRule::parse(text).map(Self::Resolve),
            Some(word) if word.starts_with("Unix") => {
                match (
                    UnixDirection::ALL
                        .into_iter()
                        .find(|dir| dir.word() == word),
                    words.next(),
                    words.next(),
                    words.next(),
                ) {
                    (Some(dir), Some(root), Some(path), None) if !text.contains('\0') => {
                        UnixRule::new(dir, root, path).map(Self::Unix)
                    }
                    _ => None,
                }
            }
            _ => return Rule::parse(text).map(Self::Address),
        }
        .ok_or_else(|| format!("expected --grant {RULE_SYNTAX}: {text}"))
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        match (self, other) {
            (Self::Address(a), Self::Address(b)) => a.intersect(*b).map(Self::Address),
            (Self::Tls(a), Self::Tls(b)) => a.intersect(b).map(Self::Tls),
            (Self::TlsClient(a), Self::TlsClient(b)) => a.intersect(b).map(Self::TlsClient),
            (Self::Resolve(a), Self::Resolve(b)) => a.intersect(b).map(Self::Resolve),
            (Self::Unix(a), Self::Unix(b)) => a.intersect(b).map(Self::Unix),
            _ => None,
        }
    }

    /// Whether this is a served Net's root rule, which no grant may carry.
    pub fn is_served(&self) -> bool {
        match self {
            Self::Address(_) | Self::Resolve(_) => false,
            Self::Tls(rule) | Self::TlsClient(rule) => rule.is_served(),
            Self::Unix(rule) => rule.endpoint().is_none(),
        }
    }

    pub fn logical_size(&self) -> u64 {
        match self {
            Self::Address(_) => 37,
            Self::Tls(rule) | Self::TlsClient(rule) => 37 + rule.pattern_bytes(),
            Self::Resolve(rule) => 37 + Pattern::list_bytes(&rule.0),
            Self::Unix(rule) => rule.endpoint().map_or(8, |(root, path)| {
                (8 + root.len() as u64 + path.len() as u64).next_multiple_of(8)
            }),
        }
    }
}

// A row's tag decides how it decodes, so no text tag may equal an address
// direction's tag (15c5e91f gave TlsClient UdpBind's 6 and dropped every UDP
// bind grant).
const _: () = {
    let text = [
        RuleView::TLS,
        RuleView::RESOLVE,
        RuleView::UNIX,
        RuleView::UNIX_ROOT,
        RuleView::TLS_CLIENT,
    ];
    let mut i = 0;
    while i < text.len() {
        let mut j = 0;
        while j < AddressDirection::ALL.len() {
            assert!(text[i] != AddressDirection::ALL[j] as u8);
            j += 1;
        }
        let mut k = i + 1;
        while k < text.len() {
            assert!(text[i] != text[k]);
            k += 1;
        }
        i += 1;
    }
};

/// C grant row. TLS, Resolve and Unix use the length-delimited text field.
/// Unix uses `hi` as the split between label and path. A launch-only root row
/// uses the same split with a host path and never enters the runtime rule list.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RuleView {
    pub address: RuleRow,
    pub patterns: *const u8,
    pub patterns_len: usize,
    pub trust: u8,
    pub roots: [u8; 32],
}

impl RuleView {
    pub fn address(address: Rule) -> Self {
        Self {
            address: address.into(),
            patterns: std::ptr::null(),
            patterns_len: 0,
            trust: 0,
            roots: [0; 32],
        }
    }

    const TLS: u8 = 2;
    const RESOLVE: u8 = 3;
    const UNIX: u8 = 4;
    const UNIX_ROOT: u8 = 5;
    // Above every `AddressDirection` tag (UdpBind 6, UdpSend 7): an address row's
    // direction shares this byte, so a shared tag would decode it as this kind.
    const TLS_CLIENT: u8 = 8;

    pub fn tls(rule: &TlsRule, patterns: &str) -> Self {
        Self::tls_row(Self::TLS, rule, patterns)
    }

    pub fn tls_client(rule: &TlsRule, patterns: &str) -> Self {
        Self::tls_row(Self::TLS_CLIENT, rule, patterns)
    }

    fn tls_row(dir: u8, rule: &TlsRule, patterns: &str) -> Self {
        let (first, last) = rule.ports();
        let (trust, roots) = match rule.trust() {
            TlsTrust::System => (0, [0; 32]),
            TlsTrust::Roots(roots) => (1, roots),
            TlsTrust::Any => (2, [0; 32]),
        };
        Self {
            trust,
            roots,
            ..Self::text_row(
                RuleRow {
                    dir,
                    first,
                    last,
                    ..RuleRow::default()
                },
                patterns,
            )
        }
    }

    pub fn resolve(patterns: &str) -> Self {
        Self::text_row(
            RuleRow {
                dir: Self::RESOLVE,
                ..RuleRow::default()
            },
            patterns,
        )
    }

    pub fn unix(rule: &UnixRule, text: &str) -> Self {
        let split = rule.endpoint().map_or(0, |(root, _)| root.len());
        Self::unix_text(Self::UNIX, rule.direction as u8, split, text)
    }

    pub fn unix_root(label_len: usize, text: &str) -> Self {
        Self::unix_text(Self::UNIX_ROOT, 0, label_len, text)
    }

    fn unix_text(dir: u8, family: u8, split: usize, text: &str) -> Self {
        Self::text_row(
            RuleRow {
                dir,
                family,
                hi: split as u64,
                ..RuleRow::default()
            },
            text,
        )
    }

    fn text_row(address: RuleRow, text: &str) -> Self {
        Self {
            address,
            patterns: text.as_ptr(),
            patterns_len: text.len(),
            trust: 0,
            roots: [0; 32],
        }
    }

    pub fn is_unix(self) -> bool {
        self.address.dir == Self::UNIX
    }

    pub fn is_resolve(self) -> bool {
        self.address.dir == Self::RESOLVE
    }

    pub fn is_unix_root(self) -> bool {
        self.address.dir == Self::UNIX_ROOT
    }

    /// # Safety
    /// The row pins `patterns_len` readable bytes at `patterns`.
    pub unsafe fn decode_unix_root(&self) -> Option<(&str, &str)> {
        if !self.is_unix_root() {
            return None;
        }
        let (label, path) = unsafe { self.text()? }.split_at_checked(self.address.hi as usize)?;
        (!label.is_empty() && !label.contains('\0') && unix_root_path(path))
            .then_some((label, path))
    }

    unsafe fn text(&self) -> Option<&str> {
        if self.patterns_len == 0 {
            return Some("");
        }
        if self.patterns.is_null() {
            return None;
        }
        let patterns = unsafe { std::slice::from_raw_parts(self.patterns, self.patterns_len) };
        std::str::from_utf8(patterns).ok()
    }

    /// # Safety
    /// A text row pins `patterns_len` readable bytes at `patterns`.
    pub unsafe fn decode(self) -> Option<GrantRule> {
        if !matches!(
            self.address.dir,
            Self::TLS | Self::TLS_CLIENT | Self::RESOLVE | Self::UNIX
        ) {
            return self.address.decode().map(GrantRule::Address);
        }
        let patterns = unsafe { self.text()? };
        if self.is_unix() {
            let direction = UnixDirection::from_tag(self.address.family)?;
            let (root, path) = patterns.split_at_checked(self.address.hi as usize)?;
            return if patterns.is_empty() {
                Some(GrantRule::Unix(UnixRule::served(direction)))
            } else {
                UnixRule::new(direction, root, path).map(GrantRule::Unix)
            };
        }
        if patterns.is_empty() {
            return None;
        }
        if self.address.dir == Self::RESOLVE {
            return ResolveRule::new(patterns).map(GrantRule::Resolve);
        }
        let trust = match self.trust {
            0 => TlsTrust::System,
            1 => TlsTrust::Roots(self.roots),
            2 => TlsTrust::Any,
            _ => return None,
        };
        let rule = TlsRule::stored(patterns, self.address.first, self.address.last, trust)?;
        if self.address.dir == Self::TLS {
            return Some(GrantRule::Tls(rule));
        }
        (rule.trust() != TlsTrust::System).then_some(GrantRule::TlsClient(rule))
    }
}
