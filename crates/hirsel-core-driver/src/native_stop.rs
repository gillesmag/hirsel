//! How a [`NativeStop`] reads and what converts into one.

use super::{BuildProduct, DefPath, InstanceStop};
use std::{fmt, io};

#[derive(Debug)]
pub enum NativeStop {
    Check(String),
    Resource(crate::ResourceRefusal),
    Instances(InstanceStop),
    Entry(String),
    ForeignRecording {
        reason: String,
        site: String,
    },
    Archive(crate::code_admission::AdmissionError),
    Emit {
        definition: DefPath,
        message: String,
    },
    Link(String),
    /// The release cannot be a `.hirsel-mod` (PACK-3 `Unsupported`).
    Module(String),
    /// A packed Place module imports a runtime row outside the serving pool's PACK-7 mask.
    Pack7 {
        row: u32,
        symbol: &'static str,
        class: &'static str,
    },
    /// A coverage build's rebound body whose blocks are not its source's.
    Coverage(hirsel_core_ir::coverage::Mismatch),
    Input(io::Error),
    /// The build succeeded and its executable is stored; writing it to the
    /// requested output failed.
    Output {
        product: Box<BuildProduct>,
        error: io::Error,
    },
}

impl fmt::Display for NativeStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resource(r) => write!(f, "resource: {}", r.message),
            Self::Check(s) => write!(f, "check: {s}"),
            Self::Instances(s) => write!(f, "instances: {}", s.resource_message()),
            Self::Entry(s) => write!(f, "entry: {s}"),
            Self::ForeignRecording { reason, .. } => write!(f, "refused: {reason}"),
            Self::Archive(error) => error.fmt(f),
            Self::Emit {
                definition,
                message,
            } => write!(f, "emit {definition}: {message}"),
            Self::Link(s) => write!(f, "link: {s}"),
            Self::Module(s) => write!(f, "module: unsupported: {s}"),
            Self::Pack7 { row, symbol, class } => {
                write!(
                    f,
                    "PACK-7: serving pool refuses import row {row} ({symbol}, class {class})"
                )
            }
            Self::Coverage(mismatch) => mismatch.fmt(f),
            Self::Input(e) => write!(f, "input: {e}"),
            Self::Output { error, .. } => f.write_str(&crate::executable::output_stop(error)),
        }
    }
}
impl std::error::Error for NativeStop {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Input(error) | Self::Output { error, .. } => Some(error),
            Self::Instances(stop) => Some(stop),
            _ => None,
        }
    }
}
impl From<io::Error> for NativeStop {
    fn from(e: io::Error) -> Self {
        Self::Input(e)
    }
}
impl From<crate::code_admission::AdmissionError> for NativeStop {
    fn from(error: crate::code_admission::AdmissionError) -> Self {
        Self::Archive(error)
    }
}
