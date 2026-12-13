use super::{Reader, Wire, Writer, malformed};
use hirsel_core_ids::launch::exchange::MAX_ARGUMENT;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HubTicket {
    pub session: [u8; 16],
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubCall {
    pub ticket: HubTicket,
    pub caller: String,
    pub group_inc: u64,
    pub generation: u64,
    pub source_class: String,
    pub source_fence: Vec<u8>,
    pub store: (u64, u64),
    pub activation: u64,
    pub binding: u32,
    pub end_ns: u64,
    pub arg: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSource {
    pub caller: String,
    pub class_name: String,
    pub fence: Vec<u8>,
    pub store: (u64, u64),
    pub activation: u64,
    pub binding: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubLink {
    pub ticket: HubTicket,
    pub source: Option<LinkSource>,
    pub end_ns: u64,
    pub packet: Vec<u8>,
}

impl Wire for HubLink {
    fn put(&self, w: &mut Writer) {
        self.ticket.put(w);
        w.option(&self.source, |w, s| {
            w.bytes(s.caller.as_bytes());
            w.bytes(s.class_name.as_bytes());
            w.bytes(&s.fence);
            w.u64(s.store.0);
            w.u64(s.store.1);
            w.u64(s.activation);
            w.u32(s.binding);
        });
        w.u64(self.end_ns);
        w.bytes(&self.packet);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            ticket: HubTicket::get(r)?,
            source: r.option(|r| {
                Ok(LinkSource {
                    caller: r.string()?,
                    class_name: r.string()?,
                    fence: r.bytes()?,
                    store: (r.u64()?, r.u64()?),
                    activation: r.u64()?,
                    binding: r.u32()?,
                })
            })?,
            end_ns: r.u64()?,
            packet: hub_argument(r)?,
        })
    }
}

fn hub_argument(r: &mut Reader<'_>) -> io::Result<Vec<u8>> {
    let arg = r.slice()?;
    if arg.len() > MAX_ARGUMENT {
        return Err(malformed("oversized Hub argument"));
    }
    Ok(arg.to_vec())
}

impl Wire for HubTicket {
    fn put(&self, w: &mut Writer) {
        w.0.extend_from_slice(&self.session);
        w.u64(self.sequence);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            session: r.take(16)?.try_into().unwrap(),
            sequence: r.u64()?,
        })
    }
}

impl Wire for HubCall {
    fn put(&self, w: &mut Writer) {
        self.ticket.put(w);
        w.bytes(self.caller.as_bytes());
        w.u64(self.group_inc);
        w.u64(self.generation);
        w.bytes(self.source_class.as_bytes());
        w.bytes(&self.source_fence);
        w.u64(self.store.0);
        w.u64(self.store.1);
        w.u64(self.activation);
        w.u32(self.binding);
        w.u64(self.end_ns);
        w.bytes(&self.arg);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            ticket: HubTicket::get(r)?,
            caller: r.string()?,
            group_inc: r.u64()?,
            generation: r.u64()?,
            source_class: r.string()?,
            source_fence: r.bytes()?,
            store: (r.u64()?, r.u64()?),
            activation: r.u64()?,
            binding: r.u32()?,
            end_ns: r.u64()?,
            arg: hub_argument(r)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallScope {
    pub class_name: String,
    pub tag: [u8; 5],
    pub fence: Vec<u8>,
    pub incarnation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallExecution {
    pub group: (String, u64),
    pub store: (u64, u64),
    pub generation: u64,
    pub activation: u64,
    pub assembly: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerStamp {
    pub source: CallExecution,
    pub class: CallScope,
    pub birth: String,
    pub slot: u32,
    pub catalog: [u8; 16],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildCall {
    pub ticket: HubTicket,
    pub stamp: OwnerStamp,
    pub target: CallExecution,
    pub template: Option<[u8; 32]>,
    pub row: u32,
    pub end_ns: u64,
    pub arg: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinResult {
    No(u8),
    Live(Option<[u8; 32]>),
}

impl Wire for CallScope {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.class_name.as_bytes());
        w.0.extend_from_slice(&self.tag);
        w.bytes(&self.fence);
        w.u64(self.incarnation);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            class_name: r.string()?,
            tag: r.fixed()?,
            fence: r.bytes()?,
            incarnation: r.u64()?,
        })
    }
}

impl Wire for CallExecution {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.group.0.as_bytes());
        w.u64(self.group.1);
        w.u64(self.store.0);
        w.u64(self.store.1);
        w.u64(self.generation);
        w.u64(self.activation);
        w.0.extend_from_slice(&self.assembly);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            group: (r.string()?, r.u64()?),
            store: (r.u64()?, r.u64()?),
            generation: r.u64()?,
            activation: r.u64()?,
            assembly: r.fixed()?,
        })
    }
}

impl Wire for OwnerStamp {
    fn put(&self, w: &mut Writer) {
        self.source.put(w);
        self.class.put(w);
        w.bytes(self.birth.as_bytes());
        w.u32(self.slot);
        w.0.extend_from_slice(&self.catalog);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            source: CallExecution::get(r)?,
            class: CallScope::get(r)?,
            birth: r.string()?,
            slot: r.u32()?,
            catalog: r.fixed()?,
        })
    }
}

impl Wire for ChildCall {
    fn put(&self, w: &mut Writer) {
        self.ticket.put(w);
        self.stamp.put(w);
        self.target.put(w);
        w.option(&self.template, |w, t| w.0.extend_from_slice(t));
        w.u32(self.row);
        w.u64(self.end_ns);
        w.bytes(&self.arg);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            ticket: HubTicket::get(r)?,
            stamp: OwnerStamp::get(r)?,
            target: CallExecution::get(r)?,
            template: r.option(Reader::fixed)?,
            row: r.u32()?,
            end_ns: r.u64()?,
            arg: {
                let arg = r.slice()?;
                if arg.len() > MAX_ARGUMENT {
                    return Err(malformed("oversized ChildCall argument"));
                }
                arg.to_vec()
            },
        })
    }
}

impl Wire for PinResult {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::No(why) => {
                w.u32(0);
                w.0.push(*why);
            }
            Self::Live(template) => {
                w.u32(1);
                w.option(template, |w, t| w.0.extend_from_slice(t));
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::No(r.u8()?),
            1 => Self::Live(r.option(Reader::fixed)?),
            _ => return Err(malformed("pin result tag")),
        })
    }
}
