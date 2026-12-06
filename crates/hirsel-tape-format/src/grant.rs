//! A GRANT frame's body: the grant's kind and the bytes its frame keeps.
//! Every body encodes, and decodes back to itself; no other kind is taped.
use super::{Corrupt, Cursor, GrantKind, PAYLOAD_CHUNK, put_bytes, put_payload, put_varint};

/// The grants whose GRANT frame keeps one terminal bit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamGrant {
    Stdout,
    Stderr,
    Stdin,
}

/// The grants whose GRANT frame keeps nothing after its kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BareGrant {
    Net,
    Clock,
    Random,
    Env,
    Process,
    Tasks,
    Secret,
    Cred,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GrantBody {
    /// The argument vector, each argument as `bytes`.
    Args(Vec<u8>),
    /// A directory, writable or read-only.
    Dir {
        read_only: bool,
    },
    /// The Exec grant's logical profile snapshot.
    Exec(Vec<u8>),
    Stream {
        kind: StreamGrant,
        terminal: bool,
    },
    Bare(BareGrant),
}

/// Whether a capability snapshot (units tag 5) may carry `kind`: one a
/// unit's value can hold.
pub(super) fn crosses(kind: GrantKind) -> bool {
    use GrantKind::*;
    matches!(
        kind,
        Dir | Net | Clock | Random | Stdout | Stderr | Stdin | Env | Process | Tasks | Exec | Cred
    )
}

impl StreamGrant {
    pub fn of(kind: GrantKind) -> Option<Self> {
        match kind {
            GrantKind::Stdout => Some(Self::Stdout),
            GrantKind::Stderr => Some(Self::Stderr),
            GrantKind::Stdin => Some(Self::Stdin),
            _ => None,
        }
    }
}

impl BareGrant {
    pub fn of(kind: GrantKind) -> Option<Self> {
        match kind {
            GrantKind::Net => Some(Self::Net),
            GrantKind::Clock => Some(Self::Clock),
            GrantKind::Random => Some(Self::Random),
            GrantKind::Env => Some(Self::Env),
            GrantKind::Process => Some(Self::Process),
            GrantKind::Tasks => Some(Self::Tasks),
            GrantKind::Secret => Some(Self::Secret),
            GrantKind::Cred => Some(Self::Cred),
            _ => None,
        }
    }
}

impl From<BareGrant> for GrantBody {
    fn from(kind: BareGrant) -> Self {
        Self::Bare(kind)
    }
}

/// A stream that is not a terminal.
impl From<StreamGrant> for GrantBody {
    fn from(kind: StreamGrant) -> Self {
        Self::Stream {
            kind,
            terminal: false,
        }
    }
}

impl From<StreamGrant> for GrantKind {
    fn from(kind: StreamGrant) -> Self {
        match kind {
            StreamGrant::Stdout => Self::Stdout,
            StreamGrant::Stderr => Self::Stderr,
            StreamGrant::Stdin => Self::Stdin,
        }
    }
}

impl From<BareGrant> for GrantKind {
    fn from(kind: BareGrant) -> Self {
        match kind {
            BareGrant::Net => Self::Net,
            BareGrant::Clock => Self::Clock,
            BareGrant::Random => Self::Random,
            BareGrant::Env => Self::Env,
            BareGrant::Process => Self::Process,
            BareGrant::Tasks => Self::Tasks,
            BareGrant::Secret => Self::Secret,
            BareGrant::Cred => Self::Cred,
        }
    }
}

impl GrantBody {
    pub fn kind(&self) -> GrantKind {
        match self {
            Self::Args(_) => GrantKind::Args,
            Self::Dir { .. } => GrantKind::Dir,
            Self::Exec(_) => GrantKind::Exec,
            Self::Stream { kind, .. } => (*kind).into(),
            Self::Bare(kind) => (*kind).into(),
        }
    }

    /// The bytes the grant keeps: what a capability snapshot of it stores
    /// after its kind. A Dir's and a stream's are one bit, a bare grant's
    /// none.
    pub fn stored(&self) -> Vec<u8> {
        match self {
            Self::Args(bytes) | Self::Exec(bytes) => bytes.clone(),
            Self::Dir { read_only: bit } | Self::Stream { terminal: bit, .. } => {
                vec![u8::from(*bit)]
            }
            Self::Bare(_) => Vec::new(),
        }
    }

    /// The kind byte and body after the frame's gap; an Exec snapshot past
    /// the first chunk goes to `rest`.
    pub(super) fn encode<'a>(&'a self, out: &mut Vec<u8>, rest: &mut Vec<&'a [u8]>) {
        out.push(self.kind() as u8);
        match self {
            Self::Args(vector) => put_bytes(out, vector),
            Self::Exec(snapshot) => {
                put_varint(out, snapshot.len() as u64);
                put_payload(out, snapshot, rest);
            }
            Self::Dir { read_only: bit } | Self::Stream { terminal: bit, .. } => {
                out.push(u8::from(*bit));
            }
            Self::Bare(_) => {}
        }
    }

    /// The body after the frame's gap, and the Exec snapshot's total length
    /// its DATA frames complete.
    pub(super) fn decode(c: &mut Cursor) -> Result<(Self, usize), Corrupt> {
        let kind = GrantKind::from_tag(c.u8()?).ok_or(Corrupt)?;
        let bit = |c: &mut Cursor| match c.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Corrupt),
        };
        let body = match kind {
            GrantKind::Args => Self::Args(c.bytes()?.to_vec()),
            GrantKind::Dir => Self::Dir { read_only: bit(c)? },
            GrantKind::Exec => {
                let total = usize::try_from(c.varint()?).map_err(|_| Corrupt)?;
                let chunk = c.bytes()?;
                if chunk.len() != total.min(PAYLOAD_CHUNK) {
                    return Err(Corrupt);
                }
                return Ok((Self::Exec(chunk.to_vec()), total));
            }
            _ => match StreamGrant::of(kind) {
                Some(kind) => Self::Stream {
                    kind,
                    terminal: bit(c)?,
                },
                None => Self::Bare(BareGrant::of(kind).ok_or(Corrupt)?),
            },
        };
        Ok((body, 0))
    }
}
