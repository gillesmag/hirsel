use crate::{Code, Failure, Method, Result, TagHistory};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{cmp::Ordering, fmt, path::PathBuf, str::FromStr};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Tag(Version);

impl Tag {
    pub fn version(&self) -> &Version {
        &self.0
    }

    pub fn canonical(&self) -> String {
        format!("v{}", self.0)
    }

    pub fn cmp_precedence(&self, other: &Self) -> Ordering {
        self.0.cmp_precedence(&other.0)
    }

    /// Publication order, with a bytewise canonical tag tie-break.
    pub fn cmp_catalog(&self, other: &Self) -> Ordering {
        self.cmp_precedence(other)
            .then_with(|| self.canonical().cmp(&other.canonical()))
    }

    pub fn asset(&self, host: &str) -> String {
        format!("hirsel-{}-{host}.tar.gz", self.canonical())
    }
}

impl FromStr for Tag {
    type Err = Failure;

    fn from_str(text: &str) -> Result<Self> {
        Version::parse(text.strip_prefix('v').unwrap_or(text))
            .map(Self)
            .map_err(|_| Failure::input("version", "--version requires an exact SemVer version"))
    }
}

impl TryFrom<String> for Tag {
    type Error = Failure;

    fn try_from(text: String) -> Result<Self> {
        let tag: Self = text.parse()?;
        if text != tag.canonical() {
            return Err(Failure::integrity(
                "release record requires a canonical tag",
            ));
        }
        Ok(tag)
    }
}

impl From<Tag> for String {
    fn from(tag: Tag) -> Self {
        tag.canonical()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest([u8; 32]);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub(crate) fn finish(hash: Sha256) -> Self {
        Self(hash.finalize().into())
    }
}

impl FromStr for Digest {
    type Err = Failure;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || Failure::integrity("expected 64 hexadecimal SHA-256 digits");
        let mut digest = [0; 32];
        if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        for (slot, pair) in digest.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| invalid())?;
            *slot = u8::from_str_radix(pair, 16).map_err(|_| invalid())?;
        }
        Ok(Self(digest))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl TryFrom<String> for Digest {
    type Error = Failure;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> Self {
        digest.to_string()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Channel {
    /// Stable, or latest while no stable release exists.
    Default,
    Latest,
    Canary,
    Nightly,
    Exact(Tag),
}

impl Channel {
    /// Resolve the bootstrap policy once for either catalog transport. Exact
    /// requests bypass pointers. A missing stable may use latest, whereas a
    /// failed stable lookup propagates its failure.
    pub(crate) fn resolve<T>(
        &self,
        exact: impl FnOnce(&Tag) -> Result<T>,
        mut pointer: impl FnMut(&str) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        match self {
            Self::Exact(tag) => return exact(tag).map(Some),
            Self::Default => {
                if let Some(stable) = pointer("stable")? {
                    return Ok(Some(stable));
                }
            }
            Self::Latest => {}
            Self::Canary | Self::Nightly => return pointer(self.name()),
        }
        pointer("latest")
    }

    /// The release options of `upgrade` and the installer. A channel takes
    /// the selector name of the pointer it follows.
    pub fn select(version: Option<&str>, channel: Option<&str>) -> Result<Self> {
        match (version, channel) {
            (Some(_), Some(_)) => Err(Failure::input(
                "version",
                "--version and --channel are mutually exclusive",
            )),
            (Some(version), None) => version.parse().map(Self::Exact),
            (None, None) => Ok(Self::Default),
            (None, Some("latest")) => Ok(Self::Latest),
            (None, Some("canary")) => Ok(Self::Canary),
            (None, Some("nightly")) => Ok(Self::Nightly),
            (None, Some(_)) => Err(Failure::input(
                "channel",
                "expected latest, canary or nightly",
            )),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Latest => "latest",
            Self::Canary => "canary",
            Self::Nightly => "nightly",
            Self::Exact(_) => "exact",
        }
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pointer {
    pub tag: Tag,
    pub sums_sha256: Digest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
    v: u8,
    #[serde(deserialize_with = "nullable_pointer")]
    stable: Option<Pointer>,
    #[serde(deserialize_with = "nullable_pointer")]
    latest: Option<Pointer>,
}

// The keys are required even when explicitly set to null.
fn nullable_pointer<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Pointer>, D::Error> {
    Option::deserialize(deserializer)
}

impl Catalog {
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let catalog: Self = serde_json::from_slice(bytes)
            .map_err(|_| Failure::integrity("malformed release channels JSON"))?;
        if catalog.v != 1 {
            return Err(Failure::integrity("unsupported release channels format"));
        }
        let consistent = match (&catalog.stable, &catalog.latest) {
            (None, None) => true,
            (None, Some(latest)) => !latest.tag.0.pre.is_empty(),
            (Some(stable), Some(latest)) => {
                stable.tag.0.pre.is_empty()
                    && if latest.tag.0.pre.is_empty() {
                        stable == latest
                    } else {
                        stable.tag.cmp_catalog(&latest.tag).is_lt()
                    }
            }
            (Some(_), None) => false,
        };
        if !consistent {
            return Err(Failure::integrity(
                "inconsistent stable and latest release channels",
            ));
        }
        Ok(catalog)
    }

    pub(crate) fn take(&mut self, channel: &str) -> Option<Pointer> {
        match channel {
            "stable" => self.stable.take(),
            "latest" => self.latest.take(),
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Current,
    Ahead,
    Available,
    Planned,
}

#[derive(Debug)]
pub struct Plan {
    pub selected: Tag,
    pub target: String,
    pub sha256: Digest,
    pub asset: String,
    pub sums: Vec<u8>,
}

impl Plan {
    pub fn status(
        &self,
        channel: &Channel,
        current: Option<(&Tag, Digest)>,
        history: &TagHistory,
        dry_run: bool,
    ) -> Result<Status> {
        let observed = current
            .filter(|(tag, _)| *tag == &self.selected)
            .map(|(_, digest)| digest);
        for digest in [observed, history.get(&self.selected.canonical()).copied()]
            .into_iter()
            .flatten()
        {
            if digest != self.sha256 {
                return Err(Failure::integrity(format!(
                    "archive checksum changed for {}",
                    self.selected.canonical()
                )));
            }
        }
        if observed.is_some() {
            return Ok(Status::Current);
        }
        if !matches!(channel, Channel::Exact(_))
            && current.is_some_and(|(tag, _)| !self.selected.cmp_precedence(tag).is_gt())
        {
            return Ok(Status::Ahead);
        }
        Ok(if dry_run {
            Status::Planned
        } else {
            Status::Available
        })
    }
}

#[derive(Serialize)]
pub struct VersionFacts<'a> {
    pub version: &'a str,
    pub commit: Option<String>,
    pub compiler: &'a str,
    pub toolchain_sha256: Option<Digest>,
    pub target: &'a str,
    #[serde(serialize_with = "utf8_path")]
    pub install_prefix: Option<PathBuf>,
    pub install_method: Method,
    #[serde(serialize_with = "utf8_path")]
    pub receipt: Option<PathBuf>,
}

#[derive(Serialize)]
pub struct UpgradeFacts<'a> {
    pub status: Status,
    pub current: Option<&'a Version>,
    pub selected: &'a Version,
    pub channel: &'static str,
    #[serde(serialize_with = "utf8_path")]
    pub prefix: Option<PathBuf>,
    pub asset: &'a str,
    pub sha256: Digest,
}

fn utf8_path<S: serde::Serializer>(
    path: &Option<PathBuf>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    path.as_deref()
        .and_then(std::path::Path::to_str)
        .serialize(serializer)
}

pub(crate) fn checksum(bytes: &[u8], asset: &str, tag: &Tag, target: &str) -> Result<Digest> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| Failure::integrity("SHA256SUMS is not UTF-8"))?;
    if !text.ends_with('\n') {
        return Err(Failure::integrity(
            "SHA256SUMS has an incomplete final line",
        ));
    }
    let mut digest = None;
    for line in text.lines() {
        if !line
            .split_ascii_whitespace()
            .last()
            .is_some_and(|name| name.strip_prefix('*').unwrap_or(name) == asset)
        {
            continue;
        }
        let (raw, file) = line
            .split_at_checked(64)
            .ok_or_else(|| Failure::integrity("malformed toolchain checksum row"))?;
        if !file
            .strip_prefix("  ")
            .or_else(|| file.strip_prefix(" *"))
            .is_some_and(|file| file == asset)
        {
            return Err(Failure::integrity("malformed toolchain checksum row"));
        }
        if digest.replace(raw.parse()?).is_some() {
            return Err(Failure::integrity("duplicate toolchain checksum rows"));
        }
    }
    digest.ok_or_else(|| {
        Failure::new(
            Code::UnsupportedHost,
            format!("{} has no toolchain for {target}", tag.canonical()),
        )
    })
}
