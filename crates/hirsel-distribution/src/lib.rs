//! Signed release selection, admission of verified toolchain archives and
//! the launcher-owned prefix shared by `hirsel upgrade` and the install worker.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]
// A request's prints go where `hirsel_guard::output` sends them: to the
// process's streams, waiting while one is full, or into a workspace member's
// capture. These shadow `std`'s macros in every module below.
macro_rules! print {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!($($arg)*))
    };
}
macro_rules! println {
    () => {
        ::hirsel_guard::output::write(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod archive;
mod fsx;
mod host;
mod install;
mod inventory;
pub mod launcher;
mod path;
mod release;
pub mod selection;
pub mod statements;
mod transaction;
mod transport;
mod tree;
pub mod worker;

pub use archive::{ArchiveLimits, Member, MemberKind, extract, verify_archive};
pub use install::{
    Identity, Install, Method, Owner, PathPolicy, PathStatus, Receipt, ReceiptPath, display_path,
};
pub use release::{Channel, Digest, Plan, Status, Tag, UpgradeFacts, VersionFacts};
pub use transaction::{Barrier, Hooks, Locked};
pub use transport::ReleaseSource;

/// Standalone command documented in docs/building.md under "The installation".
pub const STANDALONE_INSTALLER: &str = "curl -fsSL https://hirsel.ai/install.sh | sh";

use serde::Serialize;
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Code {
    InvalidInput,
    UnsupportedInlineToolchain,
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
            Self::UnsupportedInlineToolchain => "UnsupportedInlineToolchain",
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
            Self::InvalidInput | Self::UnsupportedInlineToolchain | Self::StaleInstall => 2,
            Self::Busy
            | Self::Unavailable
            | Self::NoSpace
            | Self::Interrupted
            | Self::Filesystem => 75,
            _ => 1,
        }
    }
}

/// What a failed mutation left published. `Committed` means the new tree is
/// active; `Unknown` means the commit point could not be read back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effect {
    #[default]
    None,
    Committed,
    Unknown,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Committed => "committed",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    pub detail: String,
    pub field: Option<&'static str>,
    pub next: Vec<String>,
    pub effect: Effect,
}

impl Failure {
    pub fn new(code: Code, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            field: None,
            next: Vec::new(),
            effect: Effect::None,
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
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Code::NoSpace,
            io::ErrorKind::Interrupted => Code::Interrupted,
            _ => Code::Filesystem,
        };
        Self::new(code, format!("{phase}: {error}"))
    }

    pub(crate) fn with_effect(self, effect: Effect) -> Self {
        Self { effect, ..self }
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
