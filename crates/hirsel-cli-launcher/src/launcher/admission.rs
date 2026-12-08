//! The admission types of the session wire (docs/spec/launch.md "The launcher", "Publish
//! and assemble"): what an `Admit` verifies, the host's approvals, the `Admitted` summary
//! with the law gate's green verdict, and why an admission failed.
use super::{Grants, Reader, Wire, Writer, malformed};
use hirsel_core_driver::native::recipe_grants::EntryBinding;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::launch::GrantKind;
use std::io;

/// What an admission verifies: a root R with its encoded recipe and objects requested via Need; a
/// publication R already in the launcher's code store; or source, a `launcher.Tree`'s
/// codec bytes, which the launcher publishes and admits as a publication, running the law
/// gate first when its flag is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Attested(Vec<u8>, Vec<u8>),
    Publication(Vec<u8>),
    Source(Vec<u8>, bool),
    Recovered(Vec<u8>),
    HubSource(Vec<u8>, u64),
    RecordingOf(Vec<u8>),
}

/// Resource bounds for one Source admission's build and law-gate children
/// (launch.md "Open classes", "Bounds").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishLimits {
    pub cpu_seconds: u64,
    pub memory_bytes: u64,
    pub wall_ms: u64,
}

/// Which child process of a Source publish reached a resource limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishChild {
    Build,
    Gate,
    Describe,
}

impl PublishChild {
    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "build child",
            Self::Gate => "law-gate child",
            Self::Describe => "describe child",
        }
    }
}

/// Which resource limit stopped a publish child, with its configured bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishLimit {
    /// Processor time limit (`RLIMIT_CPU`), in seconds.
    Cpu(u64),
    /// Memory guard limit (`HIRSEL_MEMORY_LIMIT`), in bytes.
    Memory(u64),
    /// Wall-clock limit (process-group kill), in milliseconds.
    Wall(u64),
}

/// The host's policy for one admission: whether the image records, the Foreign and Exec
/// approvals, the assembly the deploy would replace, the
/// package roots the group's source may link (launch.md "Package roots per group"), and
/// optional Source publish child bounds overriding the host policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Approvals {
    pub recording: bool,
    pub foreign: Vec<String>,
    pub exec: Vec<String>,
    pub old: Option<Vec<u8>>,
    pub packages: Vec<[u8; 32]>,
    pub publish: Option<PublishLimits>,
    pub room: Option<crate::operator::Room>,
}

/// What the host compares before `Assemble`: the new and old root limits, the grant diff
/// against the old recipe, and the new recipe's target and place allowance, which the host
/// checks NEW's preview against.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub root_limit: u64,
    pub(crate) old_root_limit: u64,
    pub grants: Grants,
    pub bindings: Vec<EntryBinding>,
    pub dedicated: Option<String>,
    pub target: String,
    pub n_place: u64,
    /// The law gate's green verdict when the admission ran it.
    pub gate: Option<Green>,
    pub sizing: Option<Vec<u8>>,
}

/// A green law gate ("The verdict"): the submitted tree's digest, the root R it publishes,
/// and the compiler identity that ran its tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Green {
    pub tree: Vec<u8>,
    pub root: Vec<u8>,
    pub toolchain: Vec<u8>,
}

/// Why an admission ended: a policy refusal printed as is, an invalid input or release,
/// or a failed assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Denied(String),
    Invalid(String),
    Unassembled(String),
    /// The checker refused submitted source; its diagnostics.
    Uncompiled(String),
    /// A Source publish child reached its CPU, memory or wall-clock limit.
    Limited(PublishChild, PublishLimit, String),
    /// The law gate's red verdict: each test that failed, stopped or did not start.
    Red(Vec<String>),
    /// The resident compiler's session was lost while the gate ran: never green and never
    /// a durable red.
    GateLost(String),
    /// Assembly refused a packed Place whose import table violates PACK-7.
    Pack7 {
        row: u32,
        symbol: String,
        class: String,
    },
    ImageFull(u64),
    AdmissionBusy,
    /// The launcher's code store lacks the publication root R: the only failure for which
    /// the host asks the operator for R's recipe.
    MissingRecipe(Vec<u8>),
    /// The host could not put recipe R's closure at the Fleet's code prefix: the publish
    /// helper's reason, or the attempt's deadline.
    CodeMissing(Vec<u8>, String),
}

impl Wire for PublishLimits {
    fn put(&self, w: &mut Writer) {
        w.u64(self.cpu_seconds);
        w.u64(self.memory_bytes);
        w.u64(self.wall_ms);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            cpu_seconds: r.u64()?,
            memory_bytes: r.u64()?,
            wall_ms: r.u64()?,
        })
    }
}

impl Wire for PublishChild {
    fn put(&self, w: &mut Writer) {
        w.u32(match self {
            Self::Build => 0,
            Self::Gate => 1,
            Self::Describe => 2,
        });
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Build,
            1 => Self::Gate,
            2 => Self::Describe,
            _ => return Err(malformed("publish child tag")),
        })
    }
}

impl Wire for PublishLimit {
    fn put(&self, w: &mut Writer) {
        let (tag, value) = match *self {
            Self::Cpu(v) => (0, v),
            Self::Memory(v) => (1, v),
            Self::Wall(v) => (2, v),
        };
        w.u32(tag);
        w.u64(value);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Cpu(r.u64()?),
            1 => Self::Memory(r.u64()?),
            2 => Self::Wall(r.u64()?),
            _ => return Err(malformed("publish limit tag")),
        })
    }
}

impl Wire for Input {
    fn put(&self, w: &mut Writer) {
        let (tag, bytes) = match self {
            Self::Attested(r, _) => (0, r),
            Self::Publication(r) => (1, r),
            Self::Source(tree, _) => (2, tree),
            Self::Recovered(proof) => (3, proof),
            Self::HubSource(tree, _) => (4, tree),
            Self::RecordingOf(assembly) => (5, assembly),
        };
        w.u32(tag);
        w.bytes(bytes);
        match self {
            Self::Attested(_, recipe) => w.bytes(recipe),
            Self::Source(_, gate) => w.bool(*gate),
            Self::HubSource(_, image_bytes) => w.u64(*image_bytes),
            _ => {}
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Attested(r.bytes()?, r.bytes()?),
            1 => Self::Publication(r.bytes()?),
            2 => Self::Source(r.bytes()?, r.bool()?),
            3 => Self::Recovered(r.bytes()?),
            4 => Self::HubSource(r.bytes()?, r.u64()?),
            5 => Self::RecordingOf(r.bytes()?),
            _ => return Err(malformed("admission input tag")),
        })
    }
}

impl Wire for EntryBinding {
    fn put(&self, w: &mut Writer) {
        w.u32(self.kind as u32);
        w.u32(self.slot);
        w.bytes(self.param.as_bytes());
        w.strings(&self.values);
        w.option(&self.policy, |w, hash| w.bytes(&hash.0));
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let kind = u8::try_from(r.u32()?)
            .ok()
            .and_then(GrantKind::from_tag)
            .ok_or_else(|| malformed("binding kind"))?;
        Ok(Self {
            kind,
            slot: r.u32()?,
            param: r.string()?,
            values: r.strings()?,
            policy: r.option(|r| {
                r.bytes()?
                    .try_into()
                    .map(ContentHash)
                    .map_err(|_| malformed("binding policy hash"))
            })?,
        })
    }
}

impl Wire for Vec<EntryBinding> {
    fn put(&self, w: &mut Writer) {
        w.len(self.len());
        for binding in self {
            binding.put(w);
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        (0..r.u32()?).map(|_| EntryBinding::get(r)).collect()
    }
}

impl Wire for Summary {
    fn put(&self, w: &mut Writer) {
        w.u64(self.root_limit);
        w.u64(self.old_root_limit);
        self.grants.put(w);
        self.bindings.put(w);
        w.option(&self.dedicated, |w, reason| w.bytes(reason.as_bytes()));
        w.bytes(self.target.as_bytes());
        w.u64(self.n_place);
        w.option(&self.gate, |w, green| {
            w.bytes(&green.tree);
            w.bytes(&green.root);
            w.bytes(&green.toolchain);
        });
        w.option(&self.sizing, |w, sizing| w.bytes(sizing));
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Summary {
            root_limit: r.u64()?,
            old_root_limit: r.u64()?,
            grants: Grants::get(r)?,
            bindings: Vec::get(r)?,
            dedicated: r.option(|r| r.string())?,
            target: r.string()?,
            n_place: r.u64()?,
            gate: r.option(|r| {
                Ok(Green {
                    tree: r.bytes()?,
                    root: r.bytes()?,
                    toolchain: r.bytes()?,
                })
            })?,
            sizing: r.option(|r| r.bytes())?,
        })
    }
}
