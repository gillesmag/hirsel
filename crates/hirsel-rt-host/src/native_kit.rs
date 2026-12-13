//! Native provider and kit operation ABI: the closed compiler and
//! tool roles, the authority each role holds, the two kit pins of a build
//! edge, and the independent admission of the producer and the target kit.
//!
//! A role declares exactly the kit inputs, operations and grants it consumes.
//! There is no authority union: a check, guest, registry or admission role
//! holds no emitter, engine or linker grant, and a module generator holds
//! exactly its one pinned engine. Each kit is admitted against its own pin
//! (origin, operation table digest, target, role and approved grants), so an
//! equal pin on both sides is still recorded and checked twice.
//!
//! Admission yields only the inputs the operation consumes. An input the
//! operation does not consume may be absent from the kit and is never handed
//! to the operation.
//!
//! The Direct roles are their own roles and operations, never a native
//! engine, an optional engine grant or a null provider. Neither holds an
//! engine, linker, child process or writable-code grant; only a standalone
//! Direct layout holds executable output and consumes the target shell.

pub mod batch;
pub mod shell;

use hirsel_core_layout::Target;
use std::collections::{BTreeMap, BTreeSet};

/// The version of the operation table and batch envelope this host speaks.
/// Version 2 adds the Direct operations (tags 10 and 11).
pub const OPERATION_ABI_VERSION: u16 = 2;

/// Operation tags retired at the Direct cutover. A retired tag is never
/// assigned to another operation; it decodes only to the operation it named
/// while that operation still ships.
pub const RETIRED_AT_CUTOVER: [u8; 1] = [5];

/// A SHA-256 digest.
pub type Digest = [u8; 32];

/// The SHA-256 digest of `bytes`.
pub fn digest(bytes: &[u8]) -> Digest {
    let mut out = [0; 32];
    out.copy_from_slice(crate::os_tls::sha256(bytes).as_ref());
    out
}

/// A pinned native code generation engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Engine {
    Cranelift,
    Llvm,
    Wasm,
}

impl Engine {
    pub const ALL: [Engine; 3] = [Engine::Cranelift, Engine::Llvm, Engine::Wasm];
}

/// A separately linked compiler or tool process root.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Role {
    Cli,
    Check,
    GuestEval,
    RegistryCheck,
    ModuleGen {
        engine: Engine,
    },
    Link,
    Admission,
    /// Direct emission: a Hirsel computation in the running root.
    DirectEmit,
    /// Direct layout. A standalone layout writes a closed executable
    /// into the target shell; otherwise it lays out a packed or slab image.
    DirectLayout {
        standalone: bool,
    },
}

impl Role {
    pub const ALL: [Role; 12] = [
        Role::Cli,
        Role::Check,
        Role::GuestEval,
        Role::RegistryCheck,
        Role::ModuleGen {
            engine: Engine::Cranelift,
        },
        Role::ModuleGen {
            engine: Engine::Llvm,
        },
        Role::ModuleGen {
            engine: Engine::Wasm,
        },
        Role::Link,
        Role::Admission,
        Role::DirectEmit,
        Role::DirectLayout { standalone: false },
        Role::DirectLayout { standalone: true },
    ];

    /// The one operation this role runs.
    pub fn operation(self) -> Operation {
        match self {
            Role::Cli => Operation::Launch,
            Role::Check => Operation::Check,
            Role::GuestEval => Operation::Evaluate,
            Role::RegistryCheck => Operation::RegistryCheck,
            Role::ModuleGen { engine } => Operation::Emit(engine),
            Role::Link => Operation::Link,
            Role::Admission => Operation::Admit,
            Role::DirectEmit => Operation::DirectEmit,
            Role::DirectLayout { .. } => Operation::DirectLayout,
        }
    }

    /// Whether this role produces output for a target kit.
    pub fn uses_target_kit(self) -> bool {
        matches!(
            self,
            Role::ModuleGen { .. } | Role::Link | Role::DirectEmit | Role::DirectLayout { .. }
        )
    }

    /// The grants this role may hold on `side`.
    pub fn authority(self, side: Side) -> GrantSet {
        use Grant::*;
        let grants: &[Grant] = match (side, self) {
            (Side::Producer, Role::Cli) => {
                &[SourceRoots, ArtifactRead, ArtifactPublish, Exec, Observe]
            }
            (Side::Producer, Role::Check | Role::RegistryCheck) => &[SourceRoots, ArtifactRead],
            (Side::Producer, Role::GuestEval) => &[ArtifactRead, Observe],
            (Side::Producer, Role::Admission) => &[ArtifactRead],
            (Side::Producer, Role::ModuleGen { engine }) => {
                return GrantSet::of(&[ArtifactRead, ArtifactPublish, Engine(engine)]);
            }
            (Side::Producer, Role::Link) => &[ArtifactRead, ArtifactPublish, Linker],
            (Side::Producer, Role::DirectEmit | Role::DirectLayout { .. }) => {
                &[ArtifactRead, ArtifactPublish]
            }
            (
                Side::Target,
                Role::ModuleGen { .. }
                | Role::DirectEmit
                | Role::DirectLayout { standalone: false },
            ) => &[ProviderBindings],
            (Side::Target, Role::Link | Role::DirectLayout { standalone: true }) => {
                &[ProviderBindings, ExecutableOutput]
            }
            (
                Side::Target,
                Role::Cli | Role::Check | Role::GuestEval | Role::RegistryCheck | Role::Admission,
            ) => &[],
        };
        GrantSet::of(grants)
    }

    /// The grants this role must hold on `side` to run its operation at all.
    pub fn requires(self, side: Side) -> GrantSet {
        use Grant::*;
        GrantSet::of(match (side, self) {
            (Side::Producer, Role::Cli) => &[Exec],
            (Side::Producer, Role::Check | Role::RegistryCheck) => &[SourceRoots],
            (
                Side::Producer,
                Role::GuestEval | Role::Admission | Role::DirectEmit | Role::DirectLayout { .. },
            ) => &[ArtifactRead],
            (Side::Producer, Role::ModuleGen { engine }) => return GrantSet::of(&[Engine(engine)]),
            (Side::Producer, Role::Link) => &[Linker],
            (Side::Target, Role::DirectLayout { standalone: true }) => {
                &[ProviderBindings, ExecutableOutput]
            }
            (
                Side::Target,
                Role::ModuleGen { .. } | Role::Link | Role::DirectEmit | Role::DirectLayout { .. },
            ) => &[ProviderBindings],
            (Side::Target, _) => &[],
        })
    }

    /// The explicit stable inventory tag; never reindexed or recycled.
    fn tag(self) -> u8 {
        match self {
            Role::Cli => 0,
            Role::Check => 1,
            Role::GuestEval => 2,
            Role::RegistryCheck => 3,
            Role::ModuleGen {
                engine: Engine::Cranelift,
            } => 4,
            Role::ModuleGen {
                engine: Engine::Llvm,
            } => 5,
            Role::ModuleGen {
                engine: Engine::Wasm,
            } => 6,
            Role::Link => 7,
            Role::Admission => 8,
            Role::DirectEmit => 9,
            Role::DirectLayout { standalone: false } => 10,
            Role::DirectLayout { standalone: true } => 11,
        }
    }

    /// The kit inputs this role consumes from the kit on `side`.
    pub fn consumes(self, side: Side) -> BTreeSet<KitInput> {
        use KitInput::*;
        let execution = [Kernel, Provider, Supervisor, Loader];
        let inputs: Vec<KitInput> = match (side, self) {
            (Side::Producer, Role::ModuleGen { engine }) => {
                execution.into_iter().chain([Engine(engine)]).collect()
            }
            (Side::Producer, Role::Link) => execution.into_iter().chain([Linker]).collect(),
            (Side::Producer, _) => execution.into(),
            (
                Side::Target,
                Role::ModuleGen { .. }
                | Role::DirectEmit
                | Role::DirectLayout { standalone: false },
            ) => vec![Provider],
            (Side::Target, Role::DirectLayout { standalone: true }) => vec![Provider, TargetShell],
            (Side::Target, Role::Link) => vec![
                Kernel,
                Provider,
                Supervisor,
                LauncherPlatform,
                Loader,
                RuntimeObjects,
            ],
            (Side::Target, _) => Vec::new(),
        };
        inputs.into_iter().collect()
    }
}

/// A native tool operation in the closed operation table.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Operation {
    Launch,
    Check,
    Evaluate,
    RegistryCheck,
    Emit(Engine),
    Link,
    Admit,
    DirectEmit,
    DirectLayout,
}

impl Operation {
    /// The explicit stable wire tag. Tags are never reindexed or recycled;
    /// see [`RETIRED_AT_CUTOVER`].
    pub fn tag(self) -> u8 {
        match self {
            Operation::Launch => 1,
            Operation::Check => 2,
            Operation::Evaluate => 3,
            Operation::RegistryCheck => 4,
            // Retired at the Direct cutover; never reassigned.
            Operation::Emit(Engine::Cranelift) => 5,
            Operation::Emit(Engine::Llvm) => 6,
            Operation::Emit(Engine::Wasm) => 7,
            Operation::Link => 8,
            Operation::Admit => 9,
            Operation::DirectEmit => 10,
            Operation::DirectLayout => 11,
        }
    }

    pub fn from_tag(tag: u8) -> Option<Self> {
        Some(match tag {
            1 => Operation::Launch,
            2 => Operation::Check,
            3 => Operation::Evaluate,
            4 => Operation::RegistryCheck,
            5 => Operation::Emit(Engine::Cranelift),
            6 => Operation::Emit(Engine::Llvm),
            7 => Operation::Emit(Engine::Wasm),
            8 => Operation::Link,
            9 => Operation::Admit,
            10 => Operation::DirectEmit,
            11 => Operation::DirectLayout,
            _ => return None,
        })
    }
}

/// A separate capability a role may hold.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Grant {
    SourceRoots,
    ArtifactRead,
    ArtifactPublish,
    Exec,
    Observe,
    Engine(Engine),
    Linker,
    ProviderBindings,
    ExecutableOutput,
}

impl Grant {
    pub const ALL: [Grant; 11] = [
        Grant::SourceRoots,
        Grant::ArtifactRead,
        Grant::ArtifactPublish,
        Grant::Exec,
        Grant::Observe,
        Grant::Engine(Engine::Cranelift),
        Grant::Engine(Engine::Llvm),
        Grant::Engine(Engine::Wasm),
        Grant::Linker,
        Grant::ProviderBindings,
        Grant::ExecutableOutput,
    ];
}

impl Grant {
    /// The explicit stable inventory tag; never reindexed or recycled.
    fn tag(self) -> u8 {
        match self {
            Grant::SourceRoots => 0,
            Grant::ArtifactRead => 1,
            Grant::ArtifactPublish => 2,
            Grant::Exec => 3,
            Grant::Observe => 4,
            Grant::Engine(Engine::Cranelift) => 5,
            Grant::Engine(Engine::Llvm) => 6,
            Grant::Engine(Engine::Wasm) => 7,
            Grant::Linker => 8,
            Grant::ProviderBindings => 9,
            Grant::ExecutableOutput => 10,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GrantSet(BTreeSet<Grant>);

impl GrantSet {
    pub fn of(grants: &[Grant]) -> Self {
        Self(grants.iter().copied().collect())
    }

    pub fn contains(&self, grant: Grant) -> bool {
        self.0.contains(&grant)
    }

    pub fn iter(&self) -> impl Iterator<Item = Grant> + '_ {
        self.0.iter().copied()
    }

    pub fn with(mut self, grant: Grant) -> Self {
        self.0.insert(grant);
        self
    }
}

/// A prebuilt object in a native kit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum KitInput {
    Kernel,
    Provider,
    Supervisor,
    LauncherPlatform,
    Loader,
    Engine(Engine),
    Linker,
    RuntimeObjects,
    /// The verified closed-executable shell ([`shell::TargetShellDescriptor`]
    /// digest), consumed only by a standalone Direct layout.
    TargetShell,
}

impl KitInput {
    pub const ALL: [KitInput; 11] = [
        KitInput::Kernel,
        KitInput::Provider,
        KitInput::Supervisor,
        KitInput::LauncherPlatform,
        KitInput::Loader,
        KitInput::Engine(Engine::Cranelift),
        KitInput::Engine(Engine::Llvm),
        KitInput::Engine(Engine::Wasm),
        KitInput::Linker,
        KitInput::RuntimeObjects,
        KitInput::TargetShell,
    ];

    /// The explicit stable inventory tag; never reindexed or recycled.
    fn tag(self) -> u8 {
        match self {
            KitInput::Kernel => 0,
            KitInput::Provider => 1,
            KitInput::Supervisor => 2,
            KitInput::LauncherPlatform => 3,
            KitInput::Loader => 4,
            KitInput::Engine(Engine::Cranelift) => 5,
            KitInput::Engine(Engine::Llvm) => 6,
            KitInput::Engine(Engine::Wasm) => 7,
            KitInput::Linker => 8,
            KitInput::RuntimeObjects => 9,
            KitInput::TargetShell => 10,
        }
    }
}

/// Which kit of a build edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Side {
    /// Runs the exact builder on its host.
    Producer,
    /// Supplies link inputs and bindings for the output.
    Target,
}

/// One kit's pin in a build edge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KitPin {
    pub origin: Digest,
    pub abi: Digest,
    /// The digest of the kit's canonical inventory: its target, approved
    /// provider grants and input digests.
    pub inventory: Digest,
    pub target: Target,
    pub role: Role,
    pub grants: GrantSet,
}

/// The two kit pins of a build edge. Both pins are recorded even when equal;
/// a role that produces no target output records no target pin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildEdge {
    pub producer: KitPin,
    pub target: Option<KitPin>,
}

/// A native kit as presented: its origin, its operation table bytes, its
/// target, its approved provider inventory and the digests of its inputs.
#[derive(Clone, Debug)]
pub struct Kit {
    pub origin: Digest,
    pub operation_table: Vec<u8>,
    pub target: Target,
    pub approved: BTreeMap<Role, GrantSet>,
    pub inputs: BTreeMap<KitInput, Digest>,
}

impl Kit {
    /// The digest of the canonical inventory encoding.
    pub fn inventory_digest(&self) -> Digest {
        let mut out = OPERATION_ABI_VERSION.to_le_bytes().to_vec();
        out.push(batch::target_tag(self.target));
        out.extend(
            u32::try_from(self.approved.len())
                .expect("closed roles")
                .to_le_bytes(),
        );
        for (role, grants) in &self.approved {
            out.push(role.tag());
            out.push(u8::try_from(grants.0.len()).expect("closed grants"));
            out.extend(grants.iter().map(Grant::tag));
        }
        out.extend(
            u32::try_from(self.inputs.len())
                .expect("closed inputs")
                .to_le_bytes(),
        );
        for (input, digest) in &self.inputs {
            out.push(input.tag());
            out.extend(digest);
        }
        digest(&out)
    }
}

/// Encodes an operation table: the ABI version and the sorted operation tags.
pub fn operation_table(operations: &[Operation]) -> Vec<u8> {
    let tags: BTreeSet<u8> = operations.iter().map(|op| op.tag()).collect();
    let mut out = OPERATION_ABI_VERSION.to_le_bytes().to_vec();
    out.push(
        u8::try_from(tags.len()).expect("the closed operation table has fewer than 256 operations"),
    );
    out.extend(tags);
    out
}

fn parse_operation_table(bytes: &[u8]) -> Option<BTreeSet<Operation>> {
    let (version, rest) = bytes.split_first_chunk::<2>()?;
    if u16::from_le_bytes(*version) != OPERATION_ABI_VERSION {
        return None;
    }
    let (&count, tags) = rest.split_first()?;
    if tags.len() != usize::from(count) {
        return None;
    }
    let mut operations = BTreeSet::new();
    let mut previous = None;
    for &tag in tags {
        if previous.is_some_and(|previous| previous >= tag) {
            return None;
        }
        previous = Some(tag);
        operations.insert(Operation::from_tag(tag)?);
    }
    Some(operations)
}

/// Why a kit was refused for a build edge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KitRefusal {
    /// The edge pins a target kit for a role that produces no target output,
    /// or omits it for a role that does.
    TargetPin {
        role: Role,
        pinned: bool,
    },
    /// The edge pins a kit that was not presented.
    MissingKit {
        side: Side,
    },
    Origin {
        side: Side,
    },
    Abi {
        side: Side,
    },
    /// The kit's inventory is not the pinned inventory.
    Inventory {
        side: Side,
    },
    MalformedTable {
        side: Side,
    },
    MissingOperation {
        side: Side,
        operation: Operation,
    },
    Target {
        side: Side,
        pinned: Target,
        required: Target,
    },
    KitTarget {
        side: Side,
        pinned: Target,
        kit: Target,
    },
    /// The side's pin names a role other than the operation's.
    PinRole {
        side: Side,
        pinned: Role,
    },
    /// The kit's inventory does not approve the role at all.
    UnapprovedRole {
        side: Side,
        role: Role,
    },
    WidenedGrant {
        side: Side,
        role: Role,
        grant: Grant,
    },
    /// The pin lacks a grant the role's operation needs.
    MissingGrant {
        side: Side,
        role: Role,
        grant: Grant,
    },
    UnapprovedGrant {
        side: Side,
        role: Role,
        grant: Grant,
    },
    MissingInput {
        side: Side,
        input: KitInput,
    },
}

/// A kit admitted for one side of an edge, holding only the consumed inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedKit {
    pub side: Side,
    pub pin: KitPin,
    pub inputs: BTreeMap<KitInput, Digest>,
}

/// Both admitted kits of a build edge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedEdge {
    pub role: Role,
    pub producer: AdmittedKit,
    pub target: Option<AdmittedKit>,
}

impl AdmittedEdge {
    /// The target the operation's output is for.
    pub fn output_target(&self) -> Target {
        self.target.as_ref().unwrap_or(&self.producer).pin.target
    }

    /// Whether the producer pin grants publication of the outputs.
    pub fn publishes(&self) -> bool {
        self.producer.pin.grants.contains(Grant::ArtifactPublish)
    }

    /// The consumed input digests, producer first, each side in input order.
    pub fn input_digests(&self) -> Vec<Digest> {
        let target = self.target.iter().flat_map(|kit| kit.inputs.values());
        self.producer
            .inputs
            .values()
            .chain(target)
            .copied()
            .collect()
    }
}

/// Admits both kits of `edge` for `role` independently, before any execution.
/// The producer kit must run on `host`; the target kit must build for
/// `output`.
pub fn admit_edge(
    role: Role,
    host: Target,
    output: Target,
    edge: &BuildEdge,
    producer: &Kit,
    target: Option<&Kit>,
) -> Result<AdmittedEdge, KitRefusal> {
    if edge.target.is_some() != role.uses_target_kit() {
        return Err(KitRefusal::TargetPin {
            role,
            pinned: edge.target.is_some(),
        });
    }
    let producer = admit_kit(Side::Producer, role, host, &edge.producer, producer)?;
    let target = match (&edge.target, target) {
        (Some(pin), Some(kit)) => Some(admit_kit(Side::Target, role, output, pin, kit)?),
        (Some(_), None) => return Err(KitRefusal::MissingKit { side: Side::Target }),
        (None, _) => None,
    };
    Ok(AdmittedEdge {
        role,
        producer,
        target,
    })
}

fn admit_kit(
    side: Side,
    role: Role,
    required: Target,
    pin: &KitPin,
    kit: &Kit,
) -> Result<AdmittedKit, KitRefusal> {
    if kit.origin != pin.origin {
        return Err(KitRefusal::Origin { side });
    }
    if digest(&kit.operation_table) != pin.abi {
        return Err(KitRefusal::Abi { side });
    }
    if kit.inventory_digest() != pin.inventory {
        return Err(KitRefusal::Inventory { side });
    }
    let operations =
        parse_operation_table(&kit.operation_table).ok_or(KitRefusal::MalformedTable { side })?;
    if pin.target != required {
        return Err(KitRefusal::Target {
            side,
            pinned: pin.target,
            required,
        });
    }
    if kit.target != pin.target {
        return Err(KitRefusal::KitTarget {
            side,
            pinned: pin.target,
            kit: kit.target,
        });
    }
    if pin.role != role {
        return Err(KitRefusal::PinRole {
            side,
            pinned: pin.role,
        });
    }
    let authority = role.authority(side);
    if let Some(grant) = pin.grants.iter().find(|grant| !authority.contains(*grant)) {
        return Err(KitRefusal::WidenedGrant { side, role, grant });
    }
    if let Some(grant) = role
        .requires(side)
        .iter()
        .find(|grant| !pin.grants.contains(*grant))
    {
        return Err(KitRefusal::MissingGrant { side, role, grant });
    }
    let approved = kit
        .approved
        .get(&role)
        .ok_or(KitRefusal::UnapprovedRole { side, role })?;
    if let Some(grant) = pin.grants.iter().find(|grant| !approved.contains(*grant)) {
        return Err(KitRefusal::UnapprovedGrant { side, role, grant });
    }
    if side == Side::Producer && !operations.contains(&role.operation()) {
        return Err(KitRefusal::MissingOperation {
            side,
            operation: role.operation(),
        });
    }
    let mut inputs = BTreeMap::new();
    for input in role.consumes(side) {
        let digest = kit
            .inputs
            .get(&input)
            .ok_or(KitRefusal::MissingInput { side, input })?;
        inputs.insert(input, *digest);
    }
    Ok(AdmittedKit {
        side,
        pin: pin.clone(),
        inputs,
    })
}
