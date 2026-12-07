//! Confined registry library admission (`docs/spec/registry.md` §2).
//!
//! Runs the `hirsel` worker under OS confinement with cleared environment and
//! descriptors, bounded binary length-delimited stdin request, bounded RFC 8785
//! JSON stdout reply, and bounded stderr diagnostics.

use crate::{Caps, Limit, Refusal, Service, host, supervise, worker};
use hirsel_core_ids::{ContentHash, PackageId};
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::AtomicBool;

/// Internal worker entry recognized by the driver and its contract evaluator.
pub const WORKER_ARG: &str = "__check-library";
pub(crate) mod staged;
pub mod wire;
use sha2::{Digest, Sha256};
pub use wire::{CanonicalError, canonical_json};
use wire::{
    LIMIT_INPUT_PREFIX, LIMIT_OUTPUT_PREFIX, MINIMUM_PREFIX, UNSUPPORTED_PREFIX, write_wire_request,
};

/// Remove launch-only syscall permissions before processing any worker input.
pub fn seal_worker() -> std::io::Result<()> {
    host::seal_worker()
}

/// Resource and input caps for registry `check_library` admission (`registry.md` §2).
/// Separate from `Caps::HOST` (16 MiB module compile default).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckLibraryCaps {
    pub cpu_seconds: u64,
    pub memory_bytes: u64,
    pub wall_ms: u64,
    pub max_raw_content_bytes: u64,
    pub max_total_content_bytes: u64,
    pub max_packages: usize,
    pub max_history_metadata_bytes: u64,
    pub output_bytes: u64,
    pub diagnostics_bytes: usize,
}

use hirsel_config_schema::registry as defaults;

impl CheckLibraryCaps {
    /// Normative registry admission caps from `docs/spec/registry.md` §2.
    pub const REGISTRY: Self = Self {
        cpu_seconds: defaults::DEFAULT_CHECK_CPU_SECONDS,
        memory_bytes: defaults::DEFAULT_CHECK_MEMORY_BYTES,
        wall_ms: defaults::DEFAULT_CHECK_WALL_MS,
        max_raw_content_bytes: defaults::DEFAULT_CHECK_RAW_BYTES,
        max_total_content_bytes: defaults::DEFAULT_CHECK_TOTAL_BYTES,
        max_packages: defaults::DEFAULT_CHECK_PACKAGES as usize,
        max_history_metadata_bytes: defaults::DEFAULT_CHECK_HISTORY_BYTES,
        output_bytes: defaults::DEFAULT_CHECK_OUTPUT_BYTES,
        diagnostics_bytes: defaults::DEFAULT_CHECK_DIAGNOSTICS_BYTES as usize,
    };
}

/// One closure entry in a [`CheckLibraryRequest`]: its claimed Phase 0 library
/// root and expanded canonical `C` bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LibraryEntry<'a> {
    pub root: ContentHash,
    pub content: &'a [u8],
}

/// One registry-verified release history tuple for a child package (`registry.md` §2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryRow {
    pub origin: String,
    pub identity: String,
    pub version: String,
    pub root: ContentHash,
}

/// Input to [`Service::check_library`].
#[derive(Clone, Copy, Debug)]
pub struct CheckLibraryRequest<'a> {
    pub root: ContentHash,
    pub content: &'a [u8],
    pub closure: &'a [LibraryEntry<'a>],
    pub history: &'a [HistoryRow],
}

/// Checked library header returned in [`CheckedLibrary`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckedHeader {
    pub identity: String,
    pub version: String,
    pub min_hirsel: String,
    pub charge: String,
}

/// One dependency binding in canonical `C` order (`registry.md` §2):
/// `[alias, id, "toolchain"] | [alias, id, "exact", tested_root] | [alias, id, "floor", tested_root, bound_version]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckedBinding {
    Toolchain {
        alias: String,
        id: String,
    },
    Exact {
        alias: String,
        id: String,
        tested_root: String,
    },
    Floor {
        alias: String,
        id: String,
        tested_root: String,
        bound_version: String,
    },
}

impl Serialize for CheckedBinding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Toolchain { alias, id } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element(alias)?;
                seq.serialize_element(id)?;
                seq.serialize_element("toolchain")?;
                seq.end()
            }
            Self::Exact {
                alias,
                id,
                tested_root,
            } => {
                let mut seq = serializer.serialize_seq(Some(4))?;
                seq.serialize_element(alias)?;
                seq.serialize_element(id)?;
                seq.serialize_element("exact")?;
                seq.serialize_element(tested_root)?;
                seq.end()
            }
            Self::Floor {
                alias,
                id,
                tested_root,
                bound_version,
            } => {
                let mut seq = serializer.serialize_seq(Some(5))?;
                seq.serialize_element(alias)?;
                seq.serialize_element(id)?;
                seq.serialize_element("floor")?;
                seq.serialize_element(tested_root)?;
                seq.serialize_element(bound_version)?;
                seq.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for CheckedBinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BindingVisitor;

        impl<'de> Visitor<'de> for BindingVisitor {
            type Value = CheckedBinding;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a binding tuple [alias, id, tag, ...]")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let alias: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let id: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let tag: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                let binding = match tag.as_str() {
                    "toolchain" => CheckedBinding::Toolchain { alias, id },
                    "exact" => {
                        let tested_root: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(3, &self))?;
                        if parse_digest(&tested_root).is_none() {
                            return Err(de::Error::custom("invalid exact binding digest"));
                        }
                        CheckedBinding::Exact {
                            alias,
                            id,
                            tested_root,
                        }
                    }
                    "floor" => {
                        let tested_root: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(3, &self))?;
                        if parse_digest(&tested_root).is_none() {
                            return Err(de::Error::custom("invalid floor binding digest"));
                        }
                        let bound_version: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(4, &self))?;
                        CheckedBinding::Floor {
                            alias,
                            id,
                            tested_root,
                            bound_version,
                        }
                    }
                    other => {
                        return Err(de::Error::custom(format!("unknown binding tag {other:?}")));
                    }
                };
                if seq.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::custom("trailing elements in binding tuple"));
                }
                Ok(binding)
            }
        }

        deserializer.deserialize_seq(BindingVisitor)
    }
}

/// Unfiltered `InterfaceV1` projection (`hirsel inspect --interface --json`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceV1 {
    pub version: u32,
    pub package: PackageId,
    pub modules: Vec<InterfaceModule>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceModule {
    pub path: Vec<String>,
    pub extends_core: bool,
    pub items: Vec<InterfaceItem>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceItem {
    pub definition: String,
    pub name: String,
    pub kind: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// §11 CoreIR authority card projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarriedAuthority {
    pub takes: Vec<String>,
    pub returns: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReachedAuthority {
    pub kinds: Vec<String>,
    pub operations: BTreeSet<String>,
    pub provided: Vec<String>,
    pub contained: BTreeSet<String>,
    pub unresolved: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AuthorityVerdict {
    Status(String),
    Kinds(Vec<String>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityCard {
    pub carried: BTreeMap<String, CarriedAuthority>,
    pub reached: BTreeMap<String, ReachedAuthority>,
    pub verdict: AuthorityVerdict,
}

/// Checked library facts returned by [`Service::check_library`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckedLibrary {
    pub root: String,
    pub header: CheckedHeader,
    pub bindings: Vec<CheckedBinding>,
    pub interface: InterfaceV1,
    pub authority: AuthorityCard,
    #[serde(skip)]
    pub facts_bytes: Vec<u8>,
    #[serde(skip)]
    pub facts_digest: String,
    #[serde(skip)]
    pub compiler_id: String,
}

impl CheckedLibrary {
    /// Serialize as RFC 8785 canonical UTF-8 JSON with no trailing newline.
    pub fn to_canonical_json(&self) -> Result<String, serde_json::Error> {
        let value = serde_json::to_value(self)?;
        canonical_json(&value).map_err(serde::ser::Error::custom)
    }

    /// Serialize as RFC 8785 canonical UTF-8 JSON bytes with no trailing newline.
    pub fn canonical_json_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        Ok(self.to_canonical_json()?.into_bytes())
    }
}

/// Parse a 64-character lowercase hex digest (`registry.md` §1).
pub fn parse_digest(text: &str) -> Option<ContentHash> {
    if text.len() != 64 || text.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let bytes: [u8; 32] = hirsel_core_ids::hex::decode(text)?.try_into().ok()?;
    Some(ContentHash(bytes))
}

fn validate_input_limits(
    head_len: u64,
    closure: impl ExactSizeIterator<Item = u64>,
    history: &[HistoryRow],
    caps: CheckLibraryCaps,
) -> Result<(), Refusal> {
    if caps.max_raw_content_bytes > caps.max_total_content_bytes
        || head_len > caps.max_raw_content_bytes
        || caps.max_history_metadata_bytes < 4
    {
        return Err(Refusal::Limit(Limit::Input));
    }
    let packages = closure
        .len()
        .checked_add(1)
        .ok_or(Refusal::Limit(Limit::Input))?;
    if packages > caps.max_packages || closure.len() > u32::MAX as usize {
        return Err(Refusal::Limit(Limit::Input));
    }
    let mut total_content = head_len;
    for len in closure {
        if len > caps.max_raw_content_bytes {
            return Err(Refusal::Limit(Limit::Input));
        }
        total_content = total_content
            .checked_add(len)
            .ok_or(Refusal::Limit(Limit::Input))?;
        if total_content > caps.max_total_content_bytes {
            return Err(Refusal::Limit(Limit::Input));
        }
    }
    if history.len() > u32::MAX as usize {
        return Err(Refusal::Limit(Limit::Input));
    }
    let mut history_bytes = 4u64;
    for row in history {
        if row.origin.len() > u32::MAX as usize
            || row.identity.len() > u32::MAX as usize
            || row.version.len() > u32::MAX as usize
        {
            return Err(Refusal::Limit(Limit::Input));
        }
        let row_size = 4u64
            .saturating_add(row.origin.len() as u64)
            .saturating_add(4)
            .saturating_add(row.identity.len() as u64)
            .saturating_add(4)
            .saturating_add(row.version.len() as u64)
            .saturating_add(32);
        history_bytes = history_bytes
            .checked_add(row_size)
            .ok_or(Refusal::Limit(Limit::Input))?;
        if history_bytes > caps.max_history_metadata_bytes {
            return Err(Refusal::Limit(Limit::Input));
        }
    }
    Ok(())
}

pub(crate) fn run(
    service: &Service,
    request: &CheckLibraryRequest<'_>,
    caps: CheckLibraryCaps,
) -> Result<CheckedLibrary, Refusal> {
    run_cancellable(service, request, caps, &AtomicBool::new(false))
}

pub(super) fn run_cancellable(
    service: &Service,
    request: &CheckLibraryRequest<'_>,
    caps: CheckLibraryCaps,
    cancelled: &AtomicBool,
) -> Result<CheckedLibrary, Refusal> {
    // 1. Validate all input caps before taking a seat, allocating, or spawning.
    validate_input_limits(
        request.content.len() as u64,
        request
            .closure
            .iter()
            .map(|entry| entry.content.len() as u64),
        request.history,
        caps,
    )?;
    run_wire(service, request.root, caps, cancelled, |writer| {
        write_wire_request(writer, request, caps)
    })
}

fn run_wire(
    service: &Service,
    root: ContentHash,
    caps: CheckLibraryCaps,
    cancelled: &AtomicBool,
    write: impl FnOnce(&mut supervise::Input<'_>) -> std::io::Result<()> + Send,
) -> Result<CheckedLibrary, Refusal> {
    let id_line_len = wire::ID_PREFIX.len() + 65;
    let tag_len = [
        UNSUPPORTED_PREFIX,
        LIMIT_INPUT_PREFIX,
        LIMIT_OUTPUT_PREFIX,
        MINIMUM_PREFIX,
    ]
    .map(str::len)
    .into_iter()
    .max()
    .unwrap();
    let worker::Reply {
        status,
        bytes: reply_bytes,
        diagnostics: stderr_bytes,
    } = worker::run(
        service,
        WORKER_ARG,
        Caps {
            cpu_seconds: caps.cpu_seconds,
            memory_bytes: caps.memory_bytes,
            wall_ms: caps.wall_ms,
            input_bytes: caps.max_total_content_bytes,
            output_bytes: caps.output_bytes,
            diagnostics_bytes: caps.diagnostics_bytes,
        },
        caps.diagnostics_bytes.saturating_add(id_line_len + tag_len),
        cancelled,
        true,
        write,
    )?;

    let compiler_id = stderr_bytes
        .get(..id_line_len)
        .and_then(|line| std::str::from_utf8(line).ok())
        .and_then(|line| line.strip_prefix(wire::ID_PREFIX)?.strip_suffix('\n'))
        .and_then(parse_digest);
    let diagnostics = if compiler_id.is_some() {
        &stderr_bytes[id_line_len..]
    } else {
        &stderr_bytes
    };
    let said =
        String::from_utf8_lossy(&diagnostics[..diagnostics.len().min(caps.diagnostics_bytes)])
            .into_owned();
    match status.code() {
        Some(0) => {}
        Some(1) => return Err(Refusal::Rejected(said)),
        Some(2) => {
            for line in diagnostics.split(|b| *b == b'\n') {
                if let Some(reason) = line.strip_prefix(UNSUPPORTED_PREFIX.as_bytes()) {
                    return Err(Refusal::Unsupported(
                        String::from_utf8_lossy(
                            &reason[..reason.len().min(caps.diagnostics_bytes)],
                        )
                        .into_owned(),
                    ));
                }
                if let Some((required, running)) = line
                    .strip_prefix(MINIMUM_PREFIX.as_bytes())
                    .and_then(|rest| std::str::from_utf8(rest).ok())
                    .and_then(|rest| rest.split_once(' '))
                {
                    return Err(Refusal::Minimum {
                        required: required.to_owned(),
                        running: running.to_owned(),
                    });
                }
                if line.starts_with(LIMIT_INPUT_PREFIX.as_bytes()) {
                    return Err(Refusal::Limit(Limit::Input));
                }
                if line.starts_with(LIMIT_OUTPUT_PREFIX.as_bytes()) {
                    return Err(Refusal::Limit(Limit::Output));
                }
            }
            return Err(Refusal::Internal(said));
        }
        _ => {
            return Err(Refusal::Internal(format!(
                "the worker ended with {status}: {said}"
            )));
        }
    }

    let text = std::str::from_utf8(&reply_bytes)
        .map_err(|error| Refusal::Internal(format!("worker reply is not UTF-8: {error}")))?;
    let mut checked: CheckedLibrary = serde_json::from_str(text)
        .map_err(|error| Refusal::Internal(format!("malformed worker reply: {error}")))?;
    let expected_root = root.to_string();
    if checked.root != expected_root {
        return Err(Refusal::Internal(format!(
            "worker reply root {} does not match requested root {expected_root}",
            checked.root
        )));
    }
    if checked.header.charge != "charge-v1" {
        return Err(Refusal::Internal(format!(
            "worker reply carries unexpected charge policy {:?}",
            checked.header.charge
        )));
    }
    checked.compiler_id = compiler_id
        .ok_or_else(|| Refusal::Internal("missing worker compiler identity".into()))?
        .to_string();
    checked.facts_digest = ContentHash(Sha256::digest(&reply_bytes).into()).to_string();
    checked.facts_bytes = reply_bytes;
    Ok(checked)
}
