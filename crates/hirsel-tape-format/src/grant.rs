use super::units::{carrier, put_carrier};
use super::{Corrupt, Cursor, GrantKind, put_bytes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamGrant {
    Stdout,
    Stderr,
    Stdin,
}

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
    Seed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlotGrant {
    Places,
    Hub,
    ChildCall,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GrantBody {
    Args(Vec<u8>),
    Dir { read_only: bool },
    Exec(Vec<u8>),
    Stream { kind: StreamGrant, terminal: bool },
    Bare(BareGrant),
    Slot { kind: SlotGrant, binding: Vec<u8> },
}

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
            GrantKind::Seed => Some(Self::Seed),
            _ => None,
        }
    }
}

impl SlotGrant {
    pub fn of(kind: GrantKind) -> Option<Self> {
        match kind {
            GrantKind::Places => Some(Self::Places),
            GrantKind::Hub => Some(Self::Hub),
            GrantKind::ChildCall => Some(Self::ChildCall),
            _ => None,
        }
    }
}

impl From<SlotGrant> for GrantKind {
    fn from(kind: SlotGrant) -> Self {
        match kind {
            SlotGrant::Places => Self::Places,
            SlotGrant::Hub => Self::Hub,
            SlotGrant::ChildCall => Self::ChildCall,
        }
    }
}

pub(super) fn slot_binding(kind: SlotGrant, binding: &[u8]) -> Result<(), Corrupt> {
    match hirsel_core_ids::launch::SlotBinding::decode(binding) {
        Some(b) if b.kind == kind.into() => Ok(()),
        _ => Err(Corrupt),
    }
}

impl From<BareGrant> for GrantBody {
    fn from(kind: BareGrant) -> Self {
        Self::Bare(kind)
    }
}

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
            BareGrant::Seed => Self::Seed,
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
            Self::Slot { kind, .. } => (*kind).into(),
        }
    }

    pub fn stored(&self) -> Vec<u8> {
        match self {
            Self::Args(bytes) | Self::Exec(bytes) | Self::Slot { binding: bytes, .. } => {
                bytes.clone()
            }
            Self::Dir { read_only: bit } | Self::Stream { terminal: bit, .. } => {
                vec![u8::from(*bit)]
            }
            Self::Bare(_) => Vec::new(),
        }
    }

    pub(super) fn encode<'a>(&'a self, out: &mut Vec<u8>, rest: &mut Vec<&'a [u8]>) {
        out.push(self.kind() as u8);
        match self {
            Self::Args(vector) => put_bytes(out, vector),
            Self::Exec(bytes) | Self::Slot { binding: bytes, .. } => put_carrier(out, bytes, rest),
            Self::Dir { read_only: bit } | Self::Stream { terminal: bit, .. } => {
                out.push(u8::from(*bit));
            }
            Self::Bare(_) => {}
        }
    }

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
                let (total, first) = carrier(c)?;
                return Ok((Self::Exec(first.to_vec()), total));
            }
            GrantKind::Places | GrantKind::Hub | GrantKind::ChildCall => {
                let kind = SlotGrant::of(kind).ok_or(Corrupt)?;
                let (total, first) = carrier(c)?;
                let body = Self::Slot {
                    kind,
                    binding: first.to_vec(),
                };
                return Ok((body, total));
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
