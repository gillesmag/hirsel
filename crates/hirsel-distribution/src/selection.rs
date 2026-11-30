//! Select the request before opening a catalog, and bind the result to one
//! host of one authenticated release before choosing an installation path.
mod directory;
mod local;
pub use directory::{Invocation, Override, Source, Winner, discover, pinned_within};
pub use local::LocalCompiler;

use crate::{
    Digest, Failure, Result, Tag,
    install::valid_hex,
    statements::{Class, valid_tag},
};
use hirsel_config_schema::pkg_v1::ToolchainPin;
use std::{path::PathBuf, str::FromStr};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selector {
    Exact(Tag),
    Series(u64, u64),
    Stable,
    Pre,
    Canary,
    Nightly,
    /// The newest tagged release, stable or prerelease.
    Latest,
    Commit(String),
}

impl FromStr for Selector {
    type Err = Failure;

    fn from_str(text: &str) -> Result<Self> {
        match text {
            "stable" => return Ok(Self::Stable),
            "pre" => return Ok(Self::Pre),
            "canary" => return Ok(Self::Canary),
            "nightly" => return Ok(Self::Nightly),
            "latest" => return Ok(Self::Latest),
            _ => {}
        }
        if let Some(oid) = text.strip_prefix("commit:") {
            if valid_hex(oid, 40) {
                return Ok(Self::Commit(oid.to_owned()));
            }
        } else if let Ok(tag) = text.parse() {
            return Ok(Self::Exact(tag));
        } else if let Some((major, minor)) = text.split_once('.')
            && let (Ok(a), Ok(b)) = (major.parse(), minor.parse())
            && format!("{a}.{b}") == text
        {
            return Ok(Self::Series(a, b));
        }
        Err(Failure::input(
            "toolchain",
            format!("invalid toolchain selector {text:?}"),
        ))
    }
}

impl Selector {
    pub fn matches(&self, tag: &Tag, commit: &str) -> bool {
        let version = tag.version();
        let class = Class::of_tag(tag);
        match self {
            Self::Exact(wanted) => wanted == tag,
            Self::Series(major, minor) => {
                class == Class::Stable && (*major, *minor) == (version.major, version.minor)
            }
            Self::Stable => class == Class::Stable,
            Self::Pre => class == Class::Pre,
            Self::Canary => class == Class::Canary && valid_tag(tag),
            Self::Nightly => class == Class::Nightly && valid_tag(tag),
            Self::Latest => !class.is_rolling(),
            Self::Commit(oid) => oid == commit,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pin {
    pub request: Selector,
    pub release: Tag,
    pub record: Digest,
}

fn canonical_digest(text: &str) -> Result<Digest> {
    if !valid_hex(text, 64) {
        return Err(Failure::input(
            "toolchain",
            "expected 64 lowercase hexadecimal digits",
        ));
    }
    text.parse()
}

impl TryFrom<ToolchainPin> for Pin {
    type Error = Failure;

    fn try_from(pin: ToolchainPin) -> Result<Self> {
        let request: Selector = pin.request.parse()?;
        let release: Tag = pin.release.parse()?;
        if release.version().to_string() != pin.release
            || !matches!(request, Selector::Commit(_)) && !request.matches(&release, "")
        {
            return Err(Failure::input(
                "toolchain",
                format!(
                    "release {:?} does not resolve {:?}",
                    pin.release, pin.request
                ),
            ));
        }
        Ok(Self {
            request,
            release,
            record: canonical_digest(&pin.record_sha256)?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Published(Selector),
    Record(Digest),
    Pinned(Pin),
    Local {
        path: PathBuf,
        expect_commit: Option<String>,
    },
}

impl Request {
    fn explicit(text: &std::ffi::OsStr) -> Result<Self> {
        let path = std::path::Path::new(text);
        if path.is_absolute() {
            return Ok(Self::Local {
                path: path.into(),
                expect_commit: None,
            });
        }
        let text = text.to_str().ok_or_else(|| {
            Failure::input(
                "toolchain",
                "expected a UTF-8 release selector or an absolute path",
            )
        })?;
        if let Some(digest) = text.strip_prefix("record:") {
            return Ok(Self::Record(canonical_digest(digest)?));
        }
        Ok(Self::Published(text.parse()?))
    }
}

mod resolve;
pub use resolve::{Catalog, Checkpoint, Decisions, Lookup, Release, Resolution, Resolver};
pub(crate) use resolve::{check_pin_floor, read as read_statement};

#[cfg(test)]
mod tests;

impl std::fmt::Display for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exact(tag) => f.write_str(&tag.canonical()),
            Self::Series(a, b) => write!(f, "{a}.{b}"),
            Self::Stable => f.write_str("stable"),
            Self::Pre => f.write_str("pre"),
            Self::Canary => f.write_str("canary"),
            Self::Nightly => f.write_str("nightly"),
            Self::Latest => f.write_str("latest"),
            Self::Commit(oid) => write!(f, "commit:{oid}"),
        }
    }
}
