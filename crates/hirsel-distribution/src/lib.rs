//! Read-only release planning and admission of verified toolchain archives.
mod archive;
mod install;
mod release;
mod transport;

pub use archive::{ArchiveLimits, Member, MemberKind, extract, verify_archive};
pub use install::{
    Active, History, Identity, Install, Method, Owner, PathPolicy, PathStatus, Receipt,
    ReceiptPath, TagHistory, display_path,
};
pub use release::{Channel, Digest, Plan, Status, Tag, UpgradeFacts, VersionFacts};
pub use transport::ReleaseSource;

use serde::Serialize;
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Code {
    InvalidInput,
    StaleInstall,
    ExternallyManaged,
    UnownedPrefix,
    UnsupportedHost,
    ReleaseMissing,
    IntegrityFailure,
    SmokeFailed,
    Busy,
    Unavailable,
    NoSpace,
    Interrupted,
    Filesystem,
}

impl Code {
    pub fn name(self) -> &'static str {
        match self {
            Self::InvalidInput => "InvalidInput",
            Self::StaleInstall => "StaleInstall",
            Self::ExternallyManaged => "ExternallyManaged",
            Self::UnownedPrefix => "UnownedPrefix",
            Self::UnsupportedHost => "UnsupportedHost",
            Self::ReleaseMissing => "ReleaseMissing",
            Self::IntegrityFailure => "IntegrityFailure",
            Self::SmokeFailed => "SmokeFailed",
            Self::Busy => "Busy",
            Self::Unavailable => "Unavailable",
            Self::NoSpace => "NoSpace",
            Self::Interrupted => "Interrupted",
            Self::Filesystem => "Filesystem",
        }
    }

    pub fn exit(self) -> i32 {
        match self {
            Self::InvalidInput | Self::StaleInstall => 2,
            Self::Busy
            | Self::Unavailable
            | Self::NoSpace
            | Self::Interrupted
            | Self::Filesystem => 75,
            _ => 1,
        }
    }
}

#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    pub detail: String,
    pub field: Option<&'static str>,
    pub next: Vec<String>,
}

impl Failure {
    pub fn new(code: Code, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            field: None,
            next: Vec::new(),
        }
    }

    pub fn input(field: &'static str, detail: impl Into<String>) -> Self {
        Self {
            field: Some(field),
            ..Self::new(Code::InvalidInput, detail)
        }
    }

    pub(crate) fn integrity(detail: impl Into<String>) -> Self {
        Self::new(Code::IntegrityFailure, detail)
    }

    pub(crate) fn filesystem(phase: &str, error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::StorageFull => Code::NoSpace,
            io::ErrorKind::Interrupted => Code::Interrupted,
            _ => Code::Filesystem,
        };
        Self::new(code, format!("{phase}: {error}"))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for Failure {}

pub type Result<T> = std::result::Result<T, Failure>;

#[cfg(test)]
hirsel_guard::install!();
