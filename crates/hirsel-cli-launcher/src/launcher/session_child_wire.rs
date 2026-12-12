//! The session codec of the identities every frame names: attempts, groups, roles,
//! children and launches.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Install(u64),
    Serving(u64),
    Describe(Attempt),
    Preview(Attempt),
    Prepare(Attempt),
    StoreControl(u64),
    Reader(u64),
}

impl Wire for Attempt {
    fn put(&self, w: &mut Writer) {
        w.u64(self.hi);
        w.u64(self.lo);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            hi: r.u64()?,
            lo: r.u64()?,
        })
    }
}

impl Wire for Group {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.name.as_bytes());
        w.u64(self.incarnation);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            name: r.string()?,
            incarnation: r.u64()?,
        })
    }
}

impl Wire for Role {
    fn put(&self, w: &mut Writer) {
        match *self {
            Self::Install(g) => (w.u32(0), w.u64(g)).1,
            Self::Serving(g) => (w.u32(1), w.u64(g)).1,
            Self::Describe(a) => (w.u32(2), a.put(w)).1,
            Self::Preview(a) => (w.u32(3), a.put(w)).1,
            Self::Prepare(a) => (w.u32(4), a.put(w)).1,
            Self::StoreControl(g) => (w.u32(5), w.u64(g)).1,
            Self::Reader(g) => (w.u32(6), w.u64(g)).1,
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Install(r.u64()?),
            1 => Self::Serving(r.u64()?),
            2 => Self::Describe(Attempt::get(r)?),
            3 => Self::Preview(Attempt::get(r)?),
            4 => Self::Prepare(Attempt::get(r)?),
            5 => Self::StoreControl(r.u64()?),
            6 => Self::Reader(r.u64()?),
            _ => return Err(malformed("role tag")),
        })
    }
}

impl Wire for Child {
    fn put(&self, w: &mut Writer) {
        self.group.put(w);
        self.role.put(w);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            group: Group::get(r)?,
            role: Role::get(r)?,
        })
    }
}

impl Wire for Launch {
    fn put(&self, w: &mut Writer) {
        self.group.put(w);
        w.bytes(&self.assembly);
        w.strings(&self.args);
        self.mode.put(w);
        w.option(&self.recording, |w, recording| w.bytes(&recording.id));
        w.0.extend_from_slice(&self.generation);
        w.option(&self.place, |w, &(place, incarnation)| {
            w.u64(place);
            w.u64(incarnation);
        });
        w.option(&self.seat, |w, (seat, tenant)| {
            seat.put(w);
            w.bytes(tenant.as_bytes());
        });
        w.option(&self.memory, |w, &memory| w.u64(memory));
        w.option(&self.net_allowances, |w, net| net.put(w));
        w.option(&self.core_allowances, |w, cores| cores.put(w));
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let group = Group::get(r)?;
        let assembly = r.bytes()?;
        let args = r.strings()?;
        Ok(Self {
            group,
            assembly,
            args,
            mode: Mode::get(r)?,
            recording: r.option(|r| {
                Ok(Recording {
                    id: r.bytes()?,
                    capture: None,
                })
            })?,
            generation: r.fixed()?,
            place: r.option(|r| Ok((r.u64()?, r.u64()?)))?,
            seat: r.option(|r| Ok((Seat::get(r)?, r.string()?)))?,
            memory: r.option(|r| r.u64())?,
            net_allowances: r.option(crate::operator::NetAllowances::get)?,
            core_allowances: r.option(crate::operator::CoreAllowances::get)?,
        })
    }
}

impl Attempt {
    pub fn bytes(self) -> [u8; 16] {
        let mut out = [0; 16];
        out[..8].copy_from_slice(&self.hi.to_le_bytes());
        out[8..].copy_from_slice(&self.lo.to_le_bytes());
        out
    }
}

impl Launch {
    pub fn child(&self) -> Child {
        Child {
            group: self.group.clone(),
            role: self.mode.role(),
        }
    }
}
