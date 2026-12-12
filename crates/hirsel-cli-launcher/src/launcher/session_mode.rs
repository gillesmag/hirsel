//! The child mode and its launcher-session encoding.
use super::{Attempt, Reader, Role, Wire, Writer, malformed};
use hirsel_core_ids::launch::MAX_MOVE_ENVELOPE;
use std::io;

/// A recorded serving launch: the 16-byte recording ID whose catalog pin the host made
/// durable before this start. Only the ID crosses the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub id: Vec<u8>,
    /// A targeted capture's tape in the launcher's private scratch. A recorded group's start
    /// has none: its tape is `recordings/<ID hex>.tape` in its group's directory.
    pub capture: Option<std::path::PathBuf>,
}

/// `store.format.HorizonPolicy` (STORE-SPEC §12.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HorizonPolicy {
    pub request: u64,
    pub fleet: Vec<u8>,
    pub scope: Vec<u8>,
    pub revision: u64,
    pub days: u32,
    pub(crate) committed_at_ms: u64,
}

impl Wire for HorizonPolicy {
    fn put(&self, w: &mut Writer) {
        w.u64(self.request);
        w.bytes(&self.fleet);
        w.bytes(&self.scope);
        w.u64(self.revision);
        w.u32(self.days);
        w.u64(self.committed_at_ms);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            request: r.u64()?,
            fleet: r.bytes()?,
            scope: r.bytes()?,
            revision: r.u64()?,
            days: r.u32()?,
            committed_at_ms: r.u64()?,
        })
    }
}

/// `store.format.SignedHorizonPolicy` (STORE-SPEC §12.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedHorizonPolicy {
    pub policy: HorizonPolicy,
    pub signature: Vec<u8>,
}

impl Wire for SignedHorizonPolicy {
    fn put(&self, w: &mut Writer) {
        self.policy.put(w);
        w.bytes(&self.signature);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            policy: HorizonPolicy::get(r)?,
            signature: r.bytes()?,
        })
    }
}

pub(super) fn put_horizon(w: &mut Writer, policies: &[SignedHorizonPolicy]) {
    w.len(policies.len());
    for entry in policies {
        entry.put(w);
    }
}

pub(super) fn get_horizon(r: &mut Reader<'_>) -> io::Result<Vec<SignedHorizonPolicy>> {
    // Each SignedHorizonPolicy carries at least 40 bytes of fixed fields and lengths.
    let n = r.count(40)?;
    (0..n).map(|_| SignedHorizonPolicy::get(r)).collect()
}

pub(super) fn put_recipe(w: &mut Writer, recipe: &Option<[u8; 32]>) {
    w.option(recipe, |w, digest| w.bytes(digest));
}

pub(in crate::launcher) fn retention_delivery(
    horizon: &[SignedHorizonPolicy],
    recipe: &Option<[u8; 32]>,
    generation: &[u8; 32],
) -> Vec<u8> {
    if horizon.is_empty() && recipe.is_none() && *generation == [0; 32] {
        return Vec::new();
    }
    let mut out = Writer(Vec::new());
    put_horizon(&mut out, horizon);
    put_recipe(&mut out, recipe);
    out.0.extend_from_slice(generation);
    out.0
}

pub(super) fn get_recipe(r: &mut Reader<'_>) -> io::Result<Option<[u8; 32]>> {
    r.option(|r| {
        r.bytes()?
            .try_into()
            .map_err(|_| malformed("recipe digest"))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallKind {
    Genesis,
    Standalone(u64),
    Class {
        activation: u64,
        store: (u64, u64),
        binding: Vec<u8>,
        candidate: Vec<u8>,
        horizon: Vec<SignedHorizonPolicy>,
        recipe: Option<[u8; 32]>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassBound {
    pub param: u32,
    pub tag: Vec<u8>,
    pub bound: u32,
    pub fence: Vec<u8>,
    pub key_bytes: u64,
    pub seed_bytes: u64,
    pub front_origin: String,
    pub name: String,
    pub incarnation: u64,
    pub room: crate::operator::ClassRoom,
    pub tenant: String,
    pub hub: (String, u64),
}

impl crate::operator::ClassRoom {
    /// The Runner launch form of a class line's Room policy.
    pub(crate) fn launch_room(&self) -> hirsel_core_ids::launch::LaunchRoom {
        use hirsel_core_ids::launch::LaunchRoom;
        match self {
            Self::Pool(name) => LaunchRoom::Pool(name.clone()),
            Self::Process => LaunchRoom::Process,
            Self::ScopedPool(max_pools) => LaunchRoom::ScopedPool(*max_pools),
        }
    }
}

impl Wire for ClassBound {
    fn put(&self, w: &mut Writer) {
        w.u32(self.param);
        w.bytes(&self.tag);
        w.u32(self.bound);
        w.bytes(&self.fence);
        w.u64(self.key_bytes);
        w.u64(self.seed_bytes);
        w.bytes(self.front_origin.as_bytes());
        w.bytes(self.name.as_bytes());
        w.u64(self.incarnation);
        self.room.put(w);
        w.bytes(self.tenant.as_bytes());
        w.bytes(self.hub.0.as_bytes());
        w.u64(self.hub.1);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            param: r.u32()?,
            tag: r.bytes()?,
            bound: r.u32()?,
            fence: r.bytes()?,
            key_bytes: r.u64()?,
            seed_bytes: r.u64()?,
            front_origin: r.string()?,
            name: r.string()?,
            incarnation: r.u64()?,
            room: crate::operator::ClassRoom::get(r)?,
            tenant: r.string()?,
            hub: (r.string()?, r.u64()?),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServingRoom {
    OwnerPool(String),
    Required(super::ResolvedRoom),
}

impl ServingRoom {
    /// The pool whose pack host serves these Places; an owner pool is its static name.
    pub(in crate::launcher) fn pool(&self) -> Option<super::PoolId> {
        match self {
            Self::OwnerPool(name) => Some(super::PoolId::Static(name.clone())),
            Self::Required(super::ResolvedRoom::Pool(pool)) => Some(pool.clone()),
            Self::Required(super::ResolvedRoom::Process) => None,
        }
    }
}

impl Wire for ServingRoom {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::OwnerPool(name) => {
                w.u32(0);
                w.bytes(name.as_bytes());
            }
            Self::Required(room) => {
                w.u32(1);
                room.put(w);
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::OwnerPool(r.string()?)),
            1 => Ok(Self::Required(super::ResolvedRoom::get(r)?)),
            _ => Err(malformed("serving room")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Serve {
    pub activation: u64,
    pub idle: u64,
    pub candidate: Option<u64>,
    pub store_id: Option<(u64, u64)>,
    pub witness: Option<u64>,
    pub(crate) move_envelope: Vec<u8>,
    pub(crate) room: ServingRoom,
    pub horizon: Vec<SignedHorizonPolicy>,
    pub recipe: Option<[u8; 32]>,
    pub(crate) classes: Vec<ClassBound>,
    pub(crate) hub_bindings: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
}

impl Wire for Seat {
    fn put(&self, w: &mut Writer) {
        for text in [&self.endpoint, &self.region, &self.bucket, &self.prefix] {
            w.bytes(text.as_bytes());
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            endpoint: r.string()?,
            region: r.string()?,
            bucket: r.string()?,
            prefix: r.string()?,
        })
    }
}

/// Where an assembly's code closure goes before the launcher answers it (fleet.md FLT-6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodePrefix {
    pub seat: Seat,
    pub prior: Vec<Vec<u8>>,
}

impl Wire for CodePrefix {
    fn put(&self, w: &mut Writer) {
        self.seat.put(w);
        w.len(self.prior.len());
        for recipe in &self.prior {
            w.bytes(recipe);
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let seat = Seat::get(r)?;
        let n = r.count(4)?;
        let prior = (0..n).map(|_| r.bytes()).collect::<io::Result<_>>()?;
        Ok(Self { seat, prior })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreControl {
    pub activation: u64,
    pub store: (u64, u64),
    pub binding: [u8; 32],
    pub allowance: u64,
    pub n_place: u64,
    pub witness: Option<u64>,
    /// The group's start claim: the pending `Permit` or the same-host `Continue`; empty on a
    /// Directory Store.
    pub(crate) claim: Vec<u8>,
    pub horizon: Vec<SignedHorizonPolicy>,
    pub recipe: Option<[u8; 32]>,
    pub(crate) opening_recipe: Option<[u8; 32]>,
    pub(crate) opening_generation: [u8; 32],
}

impl Wire for StoreControl {
    fn put(&self, w: &mut Writer) {
        w.u64(self.activation);
        w.u64(self.store.0);
        w.u64(self.store.1);
        w.bytes(&self.binding);
        w.u64(self.allowance);
        w.u64(self.n_place);
        w.option(&self.witness, |w, &version| w.u64(version));
        w.bytes(&self.claim);
        put_horizon(w, &self.horizon);
        put_recipe(w, &self.recipe);
        put_recipe(w, &self.opening_recipe);
        w.0.extend_from_slice(&self.opening_generation);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            activation: r.u64()?,
            store: (r.u64()?, r.u64()?),
            binding: r
                .bytes()?
                .try_into()
                .map_err(|_| malformed("Store binding"))?,
            allowance: r.u64()?,
            n_place: r.u64()?,
            witness: r.option(Reader::u64)?,
            claim: r.bytes()?,
            horizon: get_horizon(r)?,
            recipe: get_recipe(r)?,
            opening_recipe: get_recipe(r)?,
            opening_generation: r.fixed()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Install(u64, InstallKind, Vec<u8>),
    Serving(u64, Serve),
    Describe(Attempt),
    Preview(Attempt, Vec<u8>),
    /// The export directory's name and the deploy's value-codec `Fates`.
    Prepare(Attempt, String, Vec<u8>),
    StoreControl(u64, StoreControl),
    Reader(u64, u64),
}

impl Mode {
    pub fn role(&self) -> Role {
        match *self {
            Self::Install(g, ..) => Role::Install(g),
            Self::Serving(g, _) => Role::Serving(g),
            Self::Describe(a) => Role::Describe(a),
            Self::Preview(a, _) => Role::Preview(a),
            Self::Prepare(a, _, _) => Role::Prepare(a),
            Self::StoreControl(g, _) => Role::StoreControl(g),
            Self::Reader(g, _) => Role::Reader(g),
        }
    }

    pub(crate) fn move_envelope(&self) -> &[u8] {
        match self {
            Self::Install(_, _, bytes) => bytes,
            Self::Serving(_, serve) => &serve.move_envelope,
            _ => &[],
        }
    }

    pub(in crate::launcher) fn retention_delivery(&self, generation: &[u8; 32]) -> Vec<u8> {
        match self {
            Self::Serving(_, serve) => {
                retention_delivery(&serve.horizon, &serve.recipe, generation)
            }
            Self::Install(
                _,
                InstallKind::Class {
                    horizon, recipe, ..
                },
                _,
            ) => retention_delivery(horizon, recipe, generation),
            Self::Install(..) => retention_delivery(&[], &None, generation),
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::launcher) struct MoveEnvelopeTooLarge(pub(in crate::launcher) usize);

impl std::fmt::Display for MoveEnvelopeTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "move envelope has {} bytes, maximum {MAX_MOVE_ENVELOPE}",
            self.0
        )
    }
}

impl std::error::Error for MoveEnvelopeTooLarge {}

fn decode_envelope(reader: &mut Reader<'_>) -> io::Result<Vec<u8>> {
    let n = reader.u32()? as usize;
    if n > MAX_MOVE_ENVELOPE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            MoveEnvelopeTooLarge(n),
        ));
    }
    Ok(reader.take(n)?.to_vec())
}

impl Wire for Mode {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Install(g, kind, envelope) => {
                w.u32(0);
                w.u64(*g);
                match kind {
                    InstallKind::Genesis => w.u32(0),
                    InstallKind::Standalone(activation) => {
                        w.u32(1);
                        w.u64(*activation);
                    }
                    InstallKind::Class {
                        activation,
                        store,
                        binding,
                        candidate,
                        horizon,
                        recipe,
                    } => {
                        w.u32(2);
                        w.u64(*activation);
                        w.u64(store.0);
                        w.u64(store.1);
                        w.bytes(binding);
                        w.bytes(candidate);
                        put_horizon(w, horizon);
                        put_recipe(w, recipe);
                    }
                }
                w.bytes(envelope);
            }
            Self::Serving(g, serve) => {
                w.u32(1);
                w.u64(*g);
                w.u64(serve.activation);
                w.u64(serve.idle);
                w.option(&serve.candidate, |w, &c| w.u64(c));
                w.option(&serve.store_id, |w, &(hi, lo)| {
                    w.u64(hi);
                    w.u64(lo);
                });
                w.option(&serve.witness, |w, &version| w.u64(version));
                w.bytes(&serve.move_envelope);
                serve.room.put(w);
                put_horizon(w, &serve.horizon);
                put_recipe(w, &serve.recipe);
                w.len(serve.classes.len());
                for bound in &serve.classes {
                    bound.put(w);
                }
                w.bytes(&serve.hub_bindings);
            }
            Self::Describe(a) => (w.u32(2), a.put(w)).1,
            Self::Preview(a, old) => {
                w.u32(3);
                a.put(w);
                w.bytes(old);
            }
            Self::Prepare(a, export, fates) => {
                w.u32(4);
                a.put(w);
                w.bytes(export.as_bytes());
                w.bytes(fates);
            }
            Self::Reader(g, activation) => {
                w.u32(6);
                w.u64(*g);
                w.u64(*activation);
            }
            Self::StoreControl(g, selected) => {
                w.u32(5);
                w.u64(*g);
                selected.put(w);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Install(
                r.u64()?,
                match r.u32()? {
                    0 => InstallKind::Genesis,
                    1 => InstallKind::Standalone(r.u64()?),
                    2 => InstallKind::Class {
                        activation: r.u64()?,
                        store: (r.u64()?, r.u64()?),
                        binding: r.bytes()?,
                        candidate: r.bytes()?,
                        horizon: get_horizon(r)?,
                        recipe: get_recipe(r)?,
                    },
                    _ => return Err(malformed("install kind tag")),
                },
                decode_envelope(r)?,
            ),
            1 => Self::Serving(
                r.u64()?,
                Serve {
                    activation: r.u64()?,
                    idle: r.u64()?,
                    candidate: r.option(Reader::u64)?,
                    store_id: r.option(|r| Ok((r.u64()?, r.u64()?)))?,
                    witness: r.option(Reader::u64)?,
                    move_envelope: decode_envelope(r)?,
                    room: ServingRoom::get(r)?,
                    horizon: get_horizon(r)?,
                    recipe: get_recipe(r)?,
                    classes: {
                        let n = r.count(12)?;
                        (0..n)
                            .map(|_| ClassBound::get(r))
                            .collect::<io::Result<_>>()?
                    },
                    hub_bindings: binding_bytes(r)?,
                },
            ),
            2 => Self::Describe(Attempt::get(r)?),
            3 => Self::Preview(Attempt::get(r)?, r.bytes()?),
            4 => Self::Prepare(Attempt::get(r)?, r.string()?, r.bytes()?),
            5 => Self::StoreControl(r.u64()?, StoreControl::get(r)?),
            6 => Self::Reader(r.u64()?, r.u64()?),
            _ => return Err(malformed("mode tag")),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Code(i32),
    Signal(i32),
    Unconfirmed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub status: Status,
    pub report: Option<Option<u64>>,
    pub readable: bool,
    pub(crate) oom_kills: Option<u64>,
    pub(crate) ordered_stop: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Pending,
    Started,
    Exited(End),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Held,
    Retiring,
    UnknownGroup,
    Mismatch,
    Image(String),
    Spawn(String),
    Unbuilt(String),
    FrontCapacity {
        requested: u64,
        available: u64,
    },
    /// Every one of `host.places.pack_processes` pack host processes is held.
    PackCapacity(u64),
}

impl Wire for Status {
    fn put(&self, w: &mut Writer) {
        match *self {
            Status::Code(code) => (w.u32(0), w.i32(code)).1,
            Status::Signal(signal) => (w.u32(1), w.i32(signal)).1,
            Status::Unconfirmed => w.u32(2),
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Status::Code(r.i32()?),
            1 => Status::Signal(r.i32()?),
            2 => Status::Unconfirmed,
            _ => return Err(malformed("status tag")),
        })
    }
}

impl Wire for End {
    fn put(&self, w: &mut Writer) {
        self.status.put(w);
        w.option(&self.report, |w, report| {
            w.option(report, |w, &due| w.u64(due));
        });
        w.bool(self.readable);
        self.oom_kills.put(w);
        w.bool(self.ordered_stop);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            status: Status::get(r)?,
            report: r.option(|r| r.option(Reader::u64))?,
            readable: r.bool()?,
            oom_kills: Wire::get(r)?,
            ordered_stop: r.bool()?,
        })
    }
}

impl Wire for Phase {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Pending => w.u32(2),
            Self::Started => w.u32(0),
            Self::Exited(end) => (w.u32(1), end.put(w)).1,
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            2 => Self::Pending,
            0 => Self::Started,
            1 => Self::Exited(End::get(r)?),
            _ => return Err(malformed("phase tag")),
        })
    }
}

impl Wire for Refusal {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Held => w.u32(0),
            Self::Retiring => w.u32(1),
            Self::UnknownGroup => w.u32(2),
            Self::Mismatch => w.u32(3),
            Self::Image(why) => (w.u32(4), w.bytes(why.as_bytes())).1,
            Self::Spawn(why) => (w.u32(5), w.bytes(why.as_bytes())).1,
            Self::Unbuilt(why) => (w.u32(6), w.bytes(why.as_bytes())).1,
            Self::FrontCapacity {
                requested,
                available,
            } => {
                w.u32(7);
                w.u64(*requested);
                w.u64(*available);
            }
            Self::PackCapacity(limit) => (w.u32(8), w.u64(*limit)).1,
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Held,
            1 => Self::Retiring,
            2 => Self::UnknownGroup,
            3 => Self::Mismatch,
            4 => Self::Image(r.string()?),
            5 => Self::Spawn(r.string()?),
            6 => Self::Unbuilt(r.string()?),
            7 => Self::FrontCapacity {
                requested: r.u64()?,
                available: r.u64()?,
            },
            8 => Self::PackCapacity(r.u64()?),
            _ => return Err(malformed("refusal tag")),
        })
    }
}

pub(super) fn binding_bytes(r: &mut Reader<'_>) -> io::Result<Vec<u8>> {
    let bytes = r.slice()?;
    if bytes.len() as u64 > hirsel_core_ids::launch::MAX_HUB_BINDINGS {
        return Err(malformed("Hub bindings limit"));
    }
    Ok(bytes.to_vec())
}
