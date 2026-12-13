use std::num::{NonZeroU32, NonZeroU64};

#[cfg(test)]
mod tests;

pub const HUB: u8 = 0x09;
pub const CHILD: u8 = 0x0a;
pub const CANCEL: u8 = 0x0b;
pub const LINK: u8 = 0x0c;
pub const ANSWER: u8 = 0x80;
pub const OFFER: u8 = 0x81;
pub const MAX_ARGUMENT: usize = 65_536;
pub const HUB_HEADER: usize = 29;
pub const CHILD_HEADER: usize = HUB_HEADER + 42;
pub const ANSWER_HEADER: usize = 10;
/// `0c ‖ id ‖ timeout_ms ‖ birth[41] ‖ base_len`, before `base ‖ tail ‖ policy`.
pub const LINK_HEADER: usize = 63;
/// `81 ‖ offer_id ‖ kind ‖ carrier ‖ registration ‖ 01 ‖ birth[41] ‖ token[16]`.
pub const OFFER_MAX: usize = 77;
pub const MAX_TIMEOUT_MS: u32 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[repr(u32)]
pub enum HostDirection {
    ToHub = 0,
    FromHub = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceWindow(NonZeroU32);

impl SourceWindow {
    pub const MAX: u32 = 32;
    pub const DEFAULT: Self = Self(NonZeroU32::new(8).unwrap());

    pub fn from_installed(word: u32) -> Option<Self> {
        NonZeroU32::new(word)
            .filter(|w| w.get() <= Self::MAX)
            .map(Self)
    }

    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

pub fn valid_birth(bytes: &[u8; 41]) -> bool {
    bytes[0] == b'c'
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(b))
}

pub fn valid_reply(reply: &[u8]) -> bool {
    match reply {
        [0, payload @ ..] => payload.len() <= MAX_ARGUMENT,
        [3 | 4 | 5 | 10 | 20..=24] => true,
        _ => false,
    }
}

/// The `80` answer to a `0c`: `00 00` Public, `00 01 ‖ registration ‖ token[16]` Tier 0,
/// `00 02 ‖ registration` Tier 1 (one fd rides on the frame), or one status byte.
pub fn valid_link_reply(reply: &[u8]) -> bool {
    match reply {
        [0, 0] | [3 | 4 | 5 | 10 | 20] => true,
        [0, 1, rest @ ..] => rest.len() == 8 + 16,
        [0, 2, rest @ ..] => rest.len() == 8,
        _ => false,
    }
}

/// A `0c` tail: exactly `Designation::frame`'s suffix, up to the policy byte:
/// `param ‖ n ‖ n×(len ‖ prefix) ‖ t∈{0,1} ‖ [len ‖ hash] ‖ (00 | 01 ‖ len ‖ label)`.
pub fn valid_link_tail(tail: &[u8]) -> bool {
    fn word(rest: &mut &[u8]) -> Option<u64> {
        let (w, tail) = rest.split_first_chunk()?;
        *rest = tail;
        Some(u64::from_le_bytes(*w))
    }
    fn field(rest: &mut &[u8]) -> Option<()> {
        let len = usize::try_from(word(rest)?).ok()?;
        *rest = rest.get(len..)?;
        Some(())
    }
    let mut rest = tail;
    let parsed = (|| {
        word(&mut rest)?;
        for _ in 0..word(&mut rest)? {
            field(&mut rest)?;
        }
        match word(&mut rest)? {
            0 => (),
            1 => field(&mut rest)?,
            _ => return None,
        }
        let (&label, tail) = rest.split_first()?;
        rest = tail;
        match label {
            0 => (),
            1 => field(&mut rest)?,
            _ => return None,
        }
        Some(())
    })();
    parsed.is_some() && rest.is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkPolicy {
    Public = 0,
    SamePack = 1,
    AnyHostLink = 2,
}

impl LinkPolicy {
    pub fn parse(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Public),
            1 => Some(Self::SamePack),
            2 => Some(Self::AnyHostLink),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Wire = 0,
    Lifecycle = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carrier {
    Tier0([u8; 16]),
    Tier1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSource<'a> {
    Hub,
    Child(&'a [u8; 41]),
    Host,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Target<'a> {
    Hub,
    Child { wake: bool, birth: &'a [u8; 41] },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Message<'a> {
    Issue {
        slot: u64,
        timeout_ms: u32,
        target: Target<'a>,
        argument: &'a [u8],
    },
    Link {
        timeout_ms: u32,
        birth: &'a [u8; 41],
        base: &'a [u8],
        tail: &'a [u8],
        policy: LinkPolicy,
    },
    Offer {
        kind: LinkKind,
        carrier: Carrier,
        registration: u64,
        source: LinkSource<'a>,
    },
    Cancel,
    Answer(&'a [u8]),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Exchange<'a> {
    pub id: NonZeroU64,
    pub message: Message<'a>,
}

pub fn max_body(opcode: u8) -> Option<usize> {
    Some(match opcode {
        HUB => HUB_HEADER + MAX_ARGUMENT,
        CHILD => CHILD_HEADER + MAX_ARGUMENT,
        LINK => LINK_HEADER + MAX_ARGUMENT,
        CANCEL => 9,
        ANSWER => ANSWER_HEADER + MAX_ARGUMENT,
        OFFER => OFFER_MAX,
        _ => return None,
    })
}

impl<'a> Exchange<'a> {
    pub fn decode(body: &'a [u8]) -> Option<Self> {
        let (&op, rest) = body.split_first()?;
        if body.len() > max_body(op)? {
            return None;
        }
        let (id, rest) = rest.split_first_chunk()?;
        let id = NonZeroU64::new(u64::from_le_bytes(*id))?;
        let message = match op {
            CANCEL if rest.is_empty() => Message::Cancel,
            ANSWER if valid_reply(rest) => Message::Answer(rest),
            LINK => {
                let (ms, rest) = rest.split_first_chunk()?;
                let (birth, rest) = rest.split_first_chunk()?;
                let (len, rest) = rest.split_first_chunk()?;
                let base_len = usize::try_from(u64::from_le_bytes(*len)).ok()?;
                let (base, rest) = rest.split_at_checked(base_len)?;
                let (&policy, tail) = rest.split_last()?;
                if !valid_birth(birth) || !valid_link_tail(tail) {
                    return None;
                }
                Message::Link {
                    timeout_ms: u32::from_le_bytes(*ms),
                    birth,
                    base,
                    tail,
                    policy: LinkPolicy::parse(policy)?,
                }
            }
            OFFER => {
                let [kind, carrier, rest @ ..] = rest else {
                    return None;
                };
                let kind = match kind {
                    0 => LinkKind::Wire,
                    1 => LinkKind::Lifecycle,
                    _ => return None,
                };
                let (registration, rest) = rest.split_first_chunk()?;
                let (source, rest) = match rest.split_first()? {
                    (0, rest) => (LinkSource::Hub, rest),
                    (1, rest) => {
                        let (birth, rest) = rest.split_first_chunk()?;
                        if !valid_birth(birth) {
                            return None;
                        }
                        (LinkSource::Child(birth), rest)
                    }
                    (2, rest) => (LinkSource::Host, rest),
                    _ => return None,
                };
                let carrier = match (carrier, rest) {
                    (1, token) => Carrier::Tier0(token.try_into().ok()?),
                    (2, []) => Carrier::Tier1,
                    _ => return None,
                };
                Message::Offer {
                    kind,
                    carrier,
                    registration: u64::from_le_bytes(*registration),
                    source,
                }
            }
            HUB | CHILD => {
                let (slot, rest) = rest.split_first_chunk()?;
                let (ms, rest) = rest.split_first_chunk()?;
                let (target, rest) = if op == CHILD {
                    let (&start @ (0 | 1), rest) = rest.split_first()? else {
                        return None;
                    };
                    let (birth, rest) = rest.split_first_chunk()?;
                    if !valid_birth(birth) {
                        return None;
                    }
                    (
                        Target::Child {
                            wake: start == 1,
                            birth,
                        },
                        rest,
                    )
                } else {
                    (Target::Hub, rest)
                };
                let (len, argument) = rest.split_first_chunk()?;
                if u64::from_le_bytes(*len) != argument.len() as u64 {
                    return None;
                }
                Message::Issue {
                    slot: u64::from_le_bytes(*slot),
                    timeout_ms: u32::from_le_bytes(*ms),
                    target,
                    argument,
                }
            }
            _ => return None,
        };
        Some(Self { id, message })
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        match &self.message {
            Message::Issue {
                slot,
                timeout_ms,
                target,
                argument,
            } if argument.len() <= MAX_ARGUMENT => {
                body.push(match target {
                    Target::Hub => HUB,
                    Target::Child { birth, .. } if valid_birth(birth) => CHILD,
                    Target::Child { .. } => return None,
                });
                body.extend(self.id.get().to_le_bytes());
                body.extend(slot.to_le_bytes());
                body.extend(timeout_ms.to_le_bytes());
                if let Target::Child { wake, birth } = target {
                    body.push(u8::from(*wake));
                    body.extend_from_slice(birth.as_slice());
                }
                body.extend((argument.len() as u64).to_le_bytes());
                body.extend_from_slice(argument);
            }
            Message::Link {
                timeout_ms,
                birth,
                base,
                tail,
                policy,
            } if valid_birth(birth)
                && valid_link_tail(tail)
                && base.len() + tail.len() <= MAX_ARGUMENT =>
            {
                body.push(LINK);
                body.extend(self.id.get().to_le_bytes());
                body.extend(timeout_ms.to_le_bytes());
                body.extend_from_slice(birth.as_slice());
                body.extend((base.len() as u64).to_le_bytes());
                body.extend_from_slice(base);
                body.extend_from_slice(tail);
                body.push(*policy as u8);
            }
            Message::Offer {
                kind,
                carrier,
                registration,
                source,
            } => {
                body.push(OFFER);
                body.extend(self.id.get().to_le_bytes());
                body.push(*kind as u8);
                body.push(match carrier {
                    Carrier::Tier0(_) => 1,
                    Carrier::Tier1 => 2,
                });
                body.extend(registration.to_le_bytes());
                match source {
                    LinkSource::Hub => body.push(0),
                    LinkSource::Child(birth) if valid_birth(birth) => {
                        body.push(1);
                        body.extend_from_slice(birth.as_slice());
                    }
                    LinkSource::Child(_) => return None,
                    LinkSource::Host => body.push(2),
                }
                if let Carrier::Tier0(token) = carrier {
                    body.extend_from_slice(token);
                }
            }
            Message::Answer(reply) if valid_reply(reply) => {
                body.push(ANSWER);
                body.extend(self.id.get().to_le_bytes());
                body.extend_from_slice(reply);
            }
            Message::Cancel => {
                body.push(CANCEL);
                body.extend(self.id.get().to_le_bytes());
            }
            _ => return None,
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend((body.len() as u64).to_le_bytes());
        out.extend(body);
        Some(out)
    }
}
