use super::{CallScope, Reader, Wire, Writer, malformed};
use std::io;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResolvedRoom {
    Pool(PoolId),
    Process,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PoolId {
    Static(String),
    Scoped(OwnerSpace, CallScope, Partition),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnerSpace {
    pub tenant: String,
    pub owner: OwnerBirth,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnerBirth {
    pub hub: (String, u64),
    pub store: (u64, u64),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Partition {
    Chosen(String),
    DelegateBirth(String),
}

impl PoolId {
    pub fn argument(&self) -> String {
        hirsel_core_ids::hex::encode(&self.encode())
    }

    pub fn from_argument(text: &str) -> Option<Self> {
        if text.bytes().any(|b| b.is_ascii_uppercase()) {
            return None;
        }
        Self::decode(&hirsel_core_ids::hex::decode(text)?).ok()
    }
}

impl Wire for ResolvedRoom {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Pool(pool) => {
                w.u32(0);
                pool.put(w);
            }
            Self::Process => w.u32(1),
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Pool(PoolId::get(r)?)),
            1 => Ok(Self::Process),
            _ => Err(malformed("resolved room")),
        }
    }
}

impl Wire for PoolId {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Static(name) => {
                w.u32(0);
                w.bytes(name.as_bytes());
            }
            Self::Scoped(owner, scope, partition) => {
                w.u32(1);
                w.bytes(owner.tenant.as_bytes());
                w.bytes(owner.owner.hub.0.as_bytes());
                w.u64(owner.owner.hub.1);
                w.u64(owner.owner.store.0);
                w.u64(owner.owner.store.1);
                scope.put(w);
                let (tag, label) = match partition {
                    Partition::Chosen(label) => (0, label),
                    Partition::DelegateBirth(birth) => (1, birth),
                };
                w.u32(tag);
                w.bytes(label.as_bytes());
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Static(r.string()?)),
            1 => {
                let owner = OwnerSpace {
                    tenant: r.string()?,
                    owner: OwnerBirth {
                        hub: (r.string()?, r.u64()?),
                        store: (r.u64()?, r.u64()?),
                    },
                };
                let scope = CallScope::get(r)?;
                let partition = match r.u32()? {
                    0 => Partition::Chosen(r.string()?),
                    1 => Partition::DelegateBirth(r.string()?),
                    _ => return Err(malformed("pool partition")),
                };
                Ok(Self::Scoped(owner, scope, partition))
            }
            _ => Err(malformed("pool id")),
        }
    }
}
