//! Authenticated publisher documents (G-51): the optional `README.md` and `USAGE.md` of a
//! package, carried beside its code as one bounded docs entry ([Packages §7]).
//!
//! The entry is outside the canonical content `C`, so editing a document never changes the
//! library root P, a build key or any cache identity. It binds to its package through its own
//! **docs digest**, which hashes the payload, and the payload names P. Registry publication
//! signs the docs digest in the publish intent beside P, identity and version.
//!
//! Payload, at most [`DOCS_LIMIT`] bytes:
//!
//! ```text
//! P (32 bytes)  README.md part  USAGE.md part
//! part = 0x00 (absent) | 0x01 <minimal unsigned LEB128 length> <UTF-8 bytes>
//! ```
//!
//! The docs digest is `H("hirsel.package-docs.v1", payload)` with PROG-10 part framing. An
//! entry holds at least one document. Every reader refuses an oversized payload, invalid
//! UTF-8, a non-canonical encoding, a payload for another root and a digest mismatch.
//!
//! [Packages §7]: ../../../docs/spec/packages.md#7-package-archives-fetching-and-the-store

use crate::package_content::Root;
use crate::package_files::{WalkError, open_directory, walk};
use crate::publication_closure::{read_number, write_number};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hex::decode_lower_32;
use std::fmt;
use std::io::Read;
use std::path::Path;

/// The whole docs entry payload, root and framing included: 64 KiB.
pub const DOCS_LIMIT: usize = 64 << 10;
/// The CAC-1 kind byte of a docs entry. It is never a bundle root.
pub const DOCS: u8 = 12;
const DOMAIN: &str = "hirsel.package-docs.v1";

/// One of the two publisher documents, in payload order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Document {
    Readme,
    Usage,
}

impl Document {
    pub const ALL: [Self; 2] = [Self::Readme, Self::Usage];

    /// The file name in the package directory and on registry GETs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Readme => "README.md",
            Self::Usage => "USAGE.md",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|document| document.name() == name)
    }
}

/// The SHA-256 docs digest, spelled `sha256:<64 hex>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DocsDigest(pub [u8; 32]);

impl DocsDigest {
    pub fn of(payload: &[u8]) -> Self {
        Self(ContentHash::of_parts(DOMAIN, [payload]).0)
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(Self(decode_lower_32(text.strip_prefix("sha256:")?)?))
    }
}

impl fmt::Display for DocsDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha256:{}", ContentHash(self.0))
    }
}

/// Why a docs entry or its inputs were refused. Every refusal is deterministic for its bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DocsRefusal {
    /// The payload, or the documents being captured, exceed [`DOCS_LIMIT`].
    TooLarge,
    /// A document is not UTF-8; `offset` is the first invalid byte.
    NotUtf8 { document: Document, offset: usize },
    /// The payload hashes to `computed`, not the digest the caller authenticated.
    DigestMismatch {
        expected: DocsDigest,
        computed: DocsDigest,
    },
    /// The payload documents another package root.
    WrongRoot { expected: Root, found: Root },
    /// An entry with neither document.
    Empty,
    /// Truncated, non-canonical or trailing bytes.
    Malformed(String),
    /// A document file could not be read from the package directory.
    Unreadable { document: Document, reason: String },
}

impl fmt::Display for DocsRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(
                f,
                "docs entry exceeds {DOCS_LIMIT} bytes (README.md and USAGE.md together)"
            ),
            Self::NotUtf8 { document, offset } => write!(
                f,
                "{} is not UTF-8 (invalid byte at offset {offset})",
                document.name()
            ),
            Self::DigestMismatch { expected, computed } => write!(
                f,
                "docs entry hashes to {computed}, but its digest is {expected}"
            ),
            Self::WrongRoot { expected, found } => {
                write!(f, "docs entry documents {found}, not {expected}")
            }
            Self::Empty => f.write_str("docs entry holds neither README.md nor USAGE.md"),
            Self::Malformed(reason) => write!(f, "malformed docs entry: {reason}"),
            Self::Unreadable { document, reason } => {
                write!(f, "{}: {reason}", document.name())
            }
        }
    }
}

impl std::error::Error for DocsRefusal {}

/// Validated publisher documents for one package root, with their canonical payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageDocs {
    root: Root,
    readme: Option<String>,
    usage: Option<String>,
    payload: Vec<u8>,
}

impl PackageDocs {
    /// Builds the entry for `root`. `Ok(None)` when both documents are absent: a package
    /// without documents has no entry.
    pub fn new(
        root: Root,
        readme: Option<Vec<u8>>,
        usage: Option<Vec<u8>>,
    ) -> Result<Option<Self>, DocsRefusal> {
        if readme.is_none() && usage.is_none() {
            return Ok(None);
        }
        let mut payload = Vec::with_capacity(
            DOCS_LIMIT
                .min(34 + readme.as_ref().map_or(0, Vec::len) + usage.as_ref().map_or(0, Vec::len)),
        );
        payload.extend_from_slice(&root.0);
        for document in [&readme, &usage] {
            match document {
                None => payload.push(0),
                Some(bytes) => {
                    payload.push(1);
                    write_number(bytes.len(), |part| payload.extend_from_slice(part));
                    payload.extend_from_slice(bytes);
                }
            }
            if payload.len() > DOCS_LIMIT {
                return Err(DocsRefusal::TooLarge);
            }
        }
        let text = |document, bytes: Option<Vec<u8>>| {
            bytes
                .map(|bytes| {
                    String::from_utf8(bytes).map_err(|error| DocsRefusal::NotUtf8 {
                        document,
                        offset: error.utf8_error().valid_up_to(),
                    })
                })
                .transpose()
        };
        Ok(Some(Self {
            root,
            readme: text(Document::Readme, readme)?,
            usage: text(Document::Usage, usage)?,
            payload,
        }))
    }

    /// Captures `README.md` and `USAGE.md` from a package directory, under the same
    /// containment walk as listed sources. A missing file is an absent document.
    pub fn capture(dir: &Path, root: Root) -> Result<Option<Self>, DocsRefusal> {
        let held = open_directory(dir).map_err(|error| DocsRefusal::Unreadable {
            document: Document::Readme,
            reason: format!("{}: {error}", dir.display()),
        })?;
        let read = |document: Document| {
            let unreadable = |error: WalkError| DocsRefusal::Unreadable {
                document,
                reason: error.explain("package", "a regular file"),
            };
            let file = match walk(&held, Path::new(document.name())).and_then(|w| w.reader()) {
                Ok((file, _)) => file,
                Err(WalkError::Missing) => return Ok(None),
                Err(error) => return Err(unreadable(error)),
            };
            let mut bytes = Vec::new();
            file.take(DOCS_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| unreadable(WalkError::Io(error)))?;
            if bytes.len() > DOCS_LIMIT {
                return Err(DocsRefusal::TooLarge);
            }
            Ok(Some(bytes))
        };
        let readme = read(Document::Readme)?;
        let usage = read(Document::Usage)?;
        Self::new(root, readme, usage)
    }

    /// Decodes a payload whose digest the caller has already authenticated.
    pub fn decode(payload: &[u8]) -> Result<Self, DocsRefusal> {
        if payload.len() > DOCS_LIMIT {
            return Err(DocsRefusal::TooLarge);
        }
        let malformed = |reason: &str| DocsRefusal::Malformed(reason.into());
        let root = Root(
            payload
                .get(..32)
                .ok_or_else(|| malformed("shorter than its root"))?
                .try_into()
                .unwrap(),
        );
        let mut at = 32;
        let mut documents = [None, None];
        for slot in &mut documents {
            let tag = *payload
                .get(at)
                .ok_or_else(|| malformed("missing document tag"))?;
            at += 1;
            match tag {
                0 => {}
                1 => {
                    let len = read_number(at, DOCS_LIMIT as u64, || {
                        let byte = payload.get(at).copied().ok_or("truncated length")?;
                        at += 1;
                        Ok(byte)
                    })
                    .map_err(DocsRefusal::Malformed)? as usize;
                    let bytes = payload
                        .get(at..at + len)
                        .ok_or_else(|| malformed("truncated document"))?;
                    at += len;
                    *slot = Some(bytes.to_vec());
                }
                _ => return Err(malformed("bad document tag")),
            }
        }
        if at != payload.len() {
            return Err(DocsRefusal::Malformed(format!("trailing bytes at {at}")));
        }
        let [readme, usage] = documents;
        Self::new(root, readme, usage)?.ok_or(DocsRefusal::Empty)
    }

    /// The authenticated reader: checks the size, the exact `expected` digest and the bound
    /// `root` before any document is exposed.
    pub fn verify(expected: DocsDigest, root: Root, payload: &[u8]) -> Result<Self, DocsRefusal> {
        if payload.len() > DOCS_LIMIT {
            return Err(DocsRefusal::TooLarge);
        }
        let computed = DocsDigest::of(payload);
        if computed != expected {
            return Err(DocsRefusal::DigestMismatch { expected, computed });
        }
        let docs = Self::decode(payload)?;
        if docs.root != root {
            return Err(DocsRefusal::WrongRoot {
                expected: root,
                found: docs.root,
            });
        }
        Ok(docs)
    }

    pub fn root(&self) -> Root {
        self.root
    }

    pub fn digest(&self) -> DocsDigest {
        DocsDigest::of(&self.payload)
    }

    /// The canonical payload, as carried in an archive and a publish submission.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The document's authenticated text; `None` is the missing-document answer.
    pub fn document(&self, document: Document) -> Option<&str> {
        match document {
            Document::Readme => self.readme.as_deref(),
            Document::Usage => self.usage.as_deref(),
        }
    }
}
