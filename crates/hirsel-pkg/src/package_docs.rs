use crate::package_content::Root;
use crate::package_files::{WalkError, open_directory, walk};
use crate::publication_closure::{read_number, write_number};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hex::decode_lower_32;
use std::fmt;
use std::io::Read;
use std::path::Path;

pub const DOCS_LIMIT: usize = 64 << 10;
pub const DOCS: u8 = 12;
const DOMAIN: &str = "hirsel.package-docs.v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Document {
    Readme,
    Usage,
}

impl Document {
    pub const ALL: [Self; 2] = [Self::Readme, Self::Usage];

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DocsRefusal {
    TooLarge,
    NotUtf8 {
        document: Document,
        offset: usize,
    },
    DigestMismatch {
        expected: DocsDigest,
        computed: DocsDigest,
    },
    WrongRoot {
        expected: Root,
        found: Root,
    },
    Empty,
    Malformed(String),
    Unreadable {
        document: Document,
        reason: String,
    },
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageDocs {
    root: Root,
    readme: Option<String>,
    usage: Option<String>,
    payload: Vec<u8>,
}

impl PackageDocs {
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

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn document(&self, document: Document) -> Option<&str> {
        match document {
            Document::Readme => self.readme.as_deref(),
            Document::Usage => self.usage.as_deref(),
        }
    }
}
