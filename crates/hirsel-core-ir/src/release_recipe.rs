//! Canonical release recipes, independent of the native toolchain.

use crate::Identity;
use crate::address::{Binding, Group, Member};
use crate::decode::{Debit, DecodeError, DecodeResult};
use crate::normal::{
    encode_identity, uleb,
    wire::{Read, Wire, invalid},
};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ids::{ContentHash, DefPath, ForeignThread, PackageId};

const MAGIC: &[u8] = b"HIRRECIP\0\x10\x00";
const NORMAL_FORM: u16 = crate::normal::VERSION;
pub const HASH_DOMAIN: &str = "hirsel.release-recipe.v16";

/// A source file an annex of the closure names, by its path, and the digest
/// of its text. An annex site names only its file; the digest is the row's.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SourceRow {
    pub path: std::sync::Arc<str>,
    pub digest: ContentHash,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectRef {
    pub hash: ContentHash,
    pub len: u64,
}

/// A 1-member non-recursive group stored inline in the recipe rather than as a
/// separate loose `ObjectKind::Group` file. Its PROG-10 `hash` is identical to
/// `Group::hash(&Group { members: vec![Member { body, slots }] }.encode())`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlineGroup {
    pub hash: ContentHash,
    pub body: ContentHash,
    pub slots: Vec<Binding>,
}

impl InlineGroup {
    pub fn from_group(hash: ContentHash, group: &Group) -> Option<Self> {
        let [member] = group.members.as_slice() else {
            return None;
        };
        if member
            .slots
            .iter()
            .any(|slot| matches!(slot, Binding::Internal(_)))
        {
            return None;
        }
        Some(Self {
            hash,
            body: member.body,
            slots: member.slots.clone(),
        })
    }

    pub fn to_group(&self) -> Group {
        Group {
            members: vec![Member {
                body: self.body,
                slots: self.slots.clone(),
            }],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BodyRef {
    pub body: ObjectRef,
    pub annex: ObjectRef,
    /// When `Some(i)`, both `body` and `annex` live inside `Recipe::packs[i]`
    /// rather than as separate loose `Body` and `Annex` objects.
    pub pack: Option<u32>,
}

impl BodyRef {
    pub const fn loose(body: ObjectRef, annex: ObjectRef) -> Self {
        Self {
            body,
            annex,
            pack: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignTarget {
    pub target: String,
    pub archive: ObjectRef,
    /// Declared system libraries for this archive row, in strictly ascending order bytewise.
    pub system: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignFunction {
    pub identity: Identity,
    pub header: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignLeaf {
    /// The module's definition path, ending with its last module component.
    pub module: DefPath,
    pub symbols: String,
    pub code: ForeignCode,
    pub functions: Vec<ForeignFunction>,
}

/// FFI-16: a native module's thread declaration and archive table, or a
/// contained module's pinned bytes and its import table in guest order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForeignCode {
    Native {
        thread: ForeignThread,
        targets: Vec<ForeignTarget>,
    },
    Wasm {
        module: ObjectRef,
        imports: ContainedImports,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Backend {
    Cranelift = 0,
    Llvm = 1,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GrantBinding {
    pub ordinal: u32,
    pub kind: GrantKind,
    pub values: Vec<String>,
    /// For a reached Foreign interface, its archive for the recipe target.
    pub archive: Option<ObjectRef>,
    /// For a configured Exec binding, the launch policy digest.
    pub policy: Option<ContentHash>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Launch {
    pub backend: Backend,
    pub target: String,
    pub root_limit: u64,
    pub n_place: u64,
    /// MAIN's Error payload is Exit, whose status the launcher returns.
    pub exit_status: bool,
    /// The closure reaches `places.accept` (host operation 228), so the launcher
    /// passes the run its `places` stream whatever its grants.
    pub accepts_place_links: bool,
    /// A bounded Runner sizing receipt for this target and root.
    pub sizing: Option<Vec<u8>>,
    pub grants: Vec<GrantBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Export {
    pub name: String,
    pub role: Role,
    pub identity: Identity,
    pub address: ContentHash,
    pub signature: ContentHash,
}

/// The closed member's PROG-10 address fixes its transitive code revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberBinding {
    pub identity: Identity,
    pub address: ContentHash,
}

impl MemberBinding {
    pub(crate) fn encode(&self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&encode_identity(&self.identity));
        bytes.extend_from_slice(&self.address.0);
    }

    pub(crate) fn decode(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            identity: Wire::read(input)?,
            address: Wire::read(input)?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placement {
    pub registration: MemberBinding,
    pub schema: MemberBinding,
    pub factory: MemberBinding,
    pub activation: MemberBinding,
}

impl Placement {
    pub fn members(&self) -> [&MemberBinding; 4] {
        [
            &self.registration,
            &self.schema,
            &self.factory,
            &self.activation,
        ]
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Serve {
    Program,
    Place(Box<Placement>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Role {
    Serve(Serve),
    Replay,
    Publish,
}

impl Role {
    fn encode(&self, bytes: &mut Vec<u8>) {
        match self {
            Self::Serve(Serve::Program) => bytes.extend_from_slice(&[0, 0]),
            Self::Serve(Serve::Place(binding)) => {
                bytes.extend_from_slice(&[0, 1]);
                for member in binding.members() {
                    member.encode(bytes);
                }
            }
            Self::Replay => bytes.push(1),
            Self::Publish => bytes.push(2),
        }
    }

    fn decode(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        match u8::read(input)? {
            0 => Ok(Self::Serve(match u8::read(input)? {
                0 => Serve::Program,
                1 => {
                    input
                        .budget
                        .charge_bytes(std::mem::size_of::<Placement>())?;
                    Serve::Place(Box::new(Placement {
                        registration: MemberBinding::decode(input)?,
                        schema: MemberBinding::decode(input)?,
                        factory: MemberBinding::decode(input)?,
                        activation: MemberBinding::decode(input)?,
                    }))
                }
                _ => return Err(DecodeError::Unsupported("Serve variant")),
            })),
            1 => Ok(Self::Replay),
            2 => Ok(Self::Publish),
            _ => Err(DecodeError::Unsupported("export role")),
        }
    }
}

impl Export {
    pub fn is_serve(&self) -> bool {
        matches!(self.role, Role::Serve(_))
    }

    pub fn serve(
        identity: Identity,
        address: ContentHash,
        signature: ContentHash,
        serve: Serve,
    ) -> Self {
        Self {
            name: "main".into(),
            role: Role::Serve(serve),
            identity,
            address,
            signature,
        }
    }

    pub fn signature(
        abi: ContentHash,
        declaration: Option<&crate::normal::ExportDeclaration>,
    ) -> ContentHash {
        match declaration {
            None => abi,
            Some(declaration) => ContentHash::of_parts(
                "hirsel.release-export-signature.v1",
                [&abi.0[..], &declaration.adapter.0],
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recipe {
    /// In ascending name order, with exactly one Serve row named main.
    pub exports: Vec<Export>,
    /// Multi-member or recursive groups stored as loose objects, in strictly
    /// increasing hash order.
    pub groups: Vec<ObjectRef>,
    /// 1-member non-recursive groups inlined in the recipe, in strictly
    /// increasing hash order and disjoint from `groups`.
    pub inline_groups: Vec<InlineGroup>,
    /// Zstd-compressed pooled closure chunks stored under `ObjectKind::Body`,
    /// in strictly increasing hash order.
    pub packs: Vec<ObjectRef>,
    /// In strictly increasing body hash order.
    pub bodies: Vec<BodyRef>,
    /// Every file an annex of the closure names, in strictly increasing path
    /// order.
    pub sources: Vec<SourceRow>,
    /// The value objects of the computed constants the closure's constant
    /// slots bind (PROG-10), in strictly increasing object hash order.
    pub values: Vec<ObjectRef>,
    /// In strictly increasing order of the module identity encoding.
    pub foreign_modules: Vec<ForeignLeaf>,
    /// In strictly increasing order of raw SHA-256.
    pub foreign_archives: Vec<ObjectRef>,
    /// Whether the serve root unit's own unit-local closure reaches a native
    /// foreign function (FFI-8 per-unit static opacity).
    pub root_reaches_native: bool,
    /// Spawnable helper identities whose unit-local closure reaches a native
    /// foreign function, in strictly increasing identity encoding order.
    pub opaque_spawns: Vec<Identity>,
    /// The units' packages the installed toolchain supplied, in strictly
    /// increasing order: where each package came from, which its name never
    /// says. Only the toolchain's `runner@1` reads the place-only words.
    pub toolchain: Vec<PackageId>,
    /// Installed checked product roots in strictly increasing digest order.
    pub prepared: Vec<ContentHash>,
    pub launch: Launch,
}

impl ObjectRef {
    fn encode(self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&self.hash.0);
        uleb(bytes, self.len);
    }

    fn decode(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            hash: Wire::read(input)?,
            len: input.unsigned()?,
        })
    }
}

pub(crate) fn text(bytes: &mut Vec<u8>, value: &str) {
    uleb(bytes, value.len() as u64);
    bytes.extend_from_slice(value.as_bytes());
}

fn ordered<T: Ord + Copy>(
    previous: &mut Option<T>,
    key: T,
    message: &'static str,
) -> DecodeResult<()> {
    if previous.is_some_and(|prior| prior >= key) {
        return Err(invalid(message));
    }
    *previous = Some(key);
    Ok(())
}

impl ForeignLeaf {
    /// FFI-9 hashes the thread byte followed by these rows without the row count.
    pub fn encode_archive_set(&self, bytes: &mut Vec<u8>) {
        bytes.push(self.thread() as u8);
        self.encode_archive_rows(bytes);
    }

    /// Upper bound on bytes written by [`Self::encode_archive_set`], for admission budgets.
    pub fn archive_set_encoded_len(&self) -> usize {
        1 + self
            .targets()
            .iter()
            .map(|row| {
                10 + row.target.len()
                    + 32
                    + 10
                    + 10
                    + row.system.iter().map(|lib| 10 + lib.len()).sum::<usize>()
            })
            .sum::<usize>()
    }

    /// Encode the archive rows without the row count.
    pub fn encode_archive_rows(&self, bytes: &mut Vec<u8>) {
        for row in self.targets() {
            text(bytes, &row.target);
            row.archive.encode(bytes);
            uleb(bytes, row.system.len() as u64);
            for lib in &row.system {
                text(bytes, lib);
            }
        }
    }

    /// A native module's thread declaration (`Any` for a contained module).
    pub fn thread(&self) -> ForeignThread {
        match self.code {
            ForeignCode::Native { thread, .. } => thread,
            ForeignCode::Wasm { .. } => ForeignThread::Any,
        }
    }

    /// A native module's archive rows; a contained module has none.
    pub fn targets(&self) -> &[ForeignTarget] {
        match &self.code {
            ForeignCode::Native { targets, .. } => targets,
            ForeignCode::Wasm { .. } => &[],
        }
    }

    /// A contained module's pinned bytes.
    pub fn wasm(&self) -> Option<ObjectRef> {
        match self.code {
            ForeignCode::Native { .. } => None,
            ForeignCode::Wasm { module, .. } => Some(module),
        }
    }

    /// A contained module's import table.
    pub fn imports(&self) -> Option<&ContainedImports> {
        match &self.code {
            ForeignCode::Native { .. } => None,
            ForeignCode::Wasm { imports, .. } => Some(imports),
        }
    }

    fn encode(&self, bytes: &mut Vec<u8>) {
        text(bytes, &self.module.definition_identity());
        text(bytes, &self.symbols);
        match &self.code {
            ForeignCode::Native { thread, targets } => {
                bytes.push(0);
                bytes.push(*thread as u8);
                uleb(bytes, targets.len() as u64);
                self.encode_archive_rows(bytes);
            }
            ForeignCode::Wasm { module, imports } => {
                bytes.push(1);
                module.encode(bytes);
                imports.encode(bytes);
            }
        }
        uleb(bytes, self.functions.len() as u64);
        for function in &self.functions {
            bytes.extend_from_slice(&encode_identity(&function.identity));
            text(bytes, &function.header);
        }
    }

    fn decode<'a>(input: &mut Read<'a, '_>, prev: &mut Option<&'a [u8]>) -> DecodeResult<Self> {
        let start = input.remaining();
        let module: DefPath = Wire::read(input)?;
        let frame = &start[..start.len() - input.remaining().len()];
        ordered(prev, frame, "unordered foreign modules")?;

        let symbols: String = Wire::read(input)?;
        let mut prefix = symbols.bytes();
        if symbols.len() > 32
            || !prefix.next().is_some_and(|b| b.is_ascii_alphabetic())
            || !prefix.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid("invalid foreign symbol prefix"));
        }

        let code = match input.take(1)?[0] {
            0 => {
                let thread = ForeignThread::from_byte(input.take(1)?[0])
                    .ok_or_else(|| invalid("invalid foreign thread"))?;
                ForeignCode::Native {
                    thread,
                    targets: Self::decode_targets(input)?,
                }
            }
            1 => ForeignCode::Wasm {
                module: ObjectRef::decode(input)?,
                imports: ContainedImports::decode(input)?,
            },
            _ => return Err(invalid("invalid foreign containment")),
        };

        let mut prev_function = None;
        let count = input.count()?;
        let functions = input.read_vec(count, |input| {
            let start = input.remaining();
            let identity: Identity = Wire::read(input)?;
            let frame = &start[..start.len() - input.remaining().len()];
            ordered(&mut prev_function, frame, "unordered foreign functions")?;
            let path = &identity.definition.0;
            if path.package != module.0.package
                || !path.modules.iter().eq(module
                    .0
                    .modules
                    .iter()
                    .chain(std::iter::once(&module.0.name)))
            {
                return Err(invalid("foreign function outside its module"));
            }
            let header = Wire::read(input)?;
            Ok(ForeignFunction { identity, header })
        })?;
        Ok(Self {
            module,
            symbols,
            code,
            functions,
        })
    }

    fn decode_targets(input: &mut Read<'_, '_>) -> DecodeResult<Vec<ForeignTarget>> {
        let mut prev_target = None;
        let count = input.count()?;
        input.read_vec(count, |input| {
            let start = input.remaining();
            let target: String = Wire::read(input)?;
            if target.is_empty()
                || target.len() > 64
                || !target
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
            {
                return Err(invalid("invalid foreign target"));
            }
            // Target rows are ordered by the text's bytes, without the length.
            let text_end = start.len() - input.remaining().len();
            ordered(
                &mut prev_target,
                &start[text_end - target.len()..text_end],
                "unordered foreign targets",
            )?;
            let archive = ObjectRef::decode(input)?;
            let mut prev_system = None;
            let system_count = input.count()?;
            let system = input.read_vec(system_count, |input| {
                let start = input.remaining();
                let library: String = Wire::read(input)?;
                if library.is_empty() {
                    return Err(invalid("empty foreign system library"));
                }
                let text_end = start.len() - input.remaining().len();
                ordered(
                    &mut prev_system,
                    &start[text_end - library.len()..text_end],
                    "unordered foreign system libraries",
                )?;
                Ok(library)
            })?;
            Ok(ForeignTarget {
                target,
                archive,
                system,
            })
        })
    }
}

impl Recipe {
    pub fn total_groups(&self) -> usize {
        self.groups.len() + self.inline_groups.len()
    }

    pub fn serve(&self) -> Option<&Export> {
        self.exports
            .iter()
            .find(|export| export.is_serve() && export.name == "main")
    }

    /// Identify obsolete objects by their old domain only to return Unsupported.
    pub fn obsolete_root(bytes: &[u8], root: ContentHash) -> bool {
        let domain = match bytes.get(..MAGIC.len()) {
            Some(b"HIRRECIP\0\x04\x00") => "hirsel.release-recipe.v4",
            Some(b"HIRRECIP\0\x05\x00") => "hirsel.release-recipe.v5",
            Some(b"HIRRECIP\0\x06\x00") => "hirsel.release-recipe.v6",
            Some(b"HIRRECIP\0\x07\x00") => "hirsel.release-recipe.v7",
            Some(b"HIRRECIP\0\x08\x00") => "hirsel.release-recipe.v8",
            Some(b"HIRRECIP\0\x09\x00") => "hirsel.release-recipe.v9",
            Some(b"HIRRECIP\0\x0a\x00") => "hirsel.release-recipe.v10",
            Some(b"HIRRECIP\0\x0b\x00") => "hirsel.release-recipe.v11",
            Some(b"HIRRECIP\0\x0c\x00") => "hirsel.release-recipe.v12",
            Some(b"HIRRECIP\0\x0d\x00") => "hirsel.release-recipe.v13",
            Some(b"HIRRECIP\0\x0e\x00") => "hirsel.release-recipe.v14",
            Some(b"HIRRECIP\0\x0f\x00") => "hirsel.release-recipe.v15",
            _ => return false,
        };
        ContentHash::of_parts(domain, [bytes]) == root
    }

    pub fn has_foreign(&self) -> bool {
        !self.foreign_modules.is_empty()
            || !self.foreign_archives.is_empty()
            || self
                .launch
                .grants
                .iter()
                .any(|grant| grant.kind == GrantKind::Foreign)
    }

    /// Encode a producer's recipe. The producer supplies the object and grant
    /// lists in their canonical order.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&NORMAL_FORM.to_le_bytes());
        uleb(&mut bytes, self.exports.len() as u64);
        for export in &self.exports {
            text(&mut bytes, &export.name);
            export.role.encode(&mut bytes);
            bytes.extend_from_slice(&encode_identity(&export.identity));
            bytes.extend_from_slice(&export.address.0);
            bytes.extend_from_slice(&export.signature.0);
        }
        uleb(&mut bytes, self.groups.len() as u64);
        for group in &self.groups {
            group.encode(&mut bytes);
        }
        uleb(&mut bytes, self.inline_groups.len() as u64);
        for inline in &self.inline_groups {
            bytes.extend_from_slice(&inline.hash.0);
            bytes.extend_from_slice(&inline.body.0);
            uleb(&mut bytes, inline.slots.len() as u64);
            for &slot in &inline.slots {
                slot.encode(&mut bytes);
            }
        }
        uleb(&mut bytes, self.packs.len() as u64);
        for pack in &self.packs {
            pack.encode(&mut bytes);
        }
        uleb(&mut bytes, self.bodies.len() as u64);
        for row in &self.bodies {
            row.body.encode(&mut bytes);
            row.annex.encode(&mut bytes);
            uleb(&mut bytes, row.pack.map_or(0, |index| u64::from(index) + 1));
        }
        uleb(&mut bytes, self.sources.len() as u64);
        for row in &self.sources {
            text(&mut bytes, &row.path);
            bytes.extend_from_slice(&row.digest.0);
        }
        uleb(&mut bytes, self.values.len() as u64);
        for value in &self.values {
            value.encode(&mut bytes);
        }
        uleb(&mut bytes, self.foreign_modules.len() as u64);
        for leaf in &self.foreign_modules {
            leaf.encode(&mut bytes);
        }
        uleb(&mut bytes, self.foreign_archives.len() as u64);
        for archive in &self.foreign_archives {
            archive.encode(&mut bytes);
        }
        bytes.push(u8::from(self.root_reaches_native));
        uleb(&mut bytes, self.opaque_spawns.len() as u64);
        for spawn in &self.opaque_spawns {
            bytes.extend_from_slice(&encode_identity(spawn));
        }
        uleb(&mut bytes, self.toolchain.len() as u64);
        for package in &self.toolchain {
            text(&mut bytes, &package.name);
            text(&mut bytes, &package.version);
        }
        uleb(&mut bytes, self.prepared.len() as u64);
        for digest in &self.prepared {
            bytes.extend_from_slice(&digest.0);
        }
        let launch = &self.launch;
        bytes.push(launch.backend as u8);
        text(&mut bytes, &launch.target);
        bytes.extend_from_slice(&launch.root_limit.to_le_bytes());
        bytes.extend_from_slice(&launch.n_place.to_le_bytes());
        bytes.push(u8::from(launch.exit_status));
        bytes.push(u8::from(launch.accepts_place_links));
        uleb(&mut bytes, launch.grants.len() as u64);
        for grant in &launch.grants {
            uleb(&mut bytes, u64::from(grant.ordinal));
            bytes.push(grant.kind as u8);
            uleb(&mut bytes, grant.values.len() as u64);
            for value in &grant.values {
                text(&mut bytes, value);
            }
            if grant.kind == GrantKind::Foreign {
                bytes.push(u8::from(grant.archive.is_some()));
                if let Some(archive) = grant.archive {
                    archive.encode(&mut bytes);
                }
            }
            if grant.kind == GrantKind::Exec && !grant.values.is_empty() {
                bytes.extend_from_slice(&grant.policy.expect("an Exec grant pins its policy").0);
            }
        }
        if let Some(sizing) = &launch.sizing {
            bytes.push(1);
            uleb(&mut bytes, sizing.len() as u64);
            bytes.extend_from_slice(sizing);
        } else {
            bytes.push(0);
        }
        bytes
    }

    pub fn hash(bytes: &[u8]) -> ContentHash {
        ContentHash::of_parts(HASH_DOMAIN, [bytes])
    }

    /// Decode the whole frame before exposing its ordered object lists.
    /// Annexes are decoded against their corresponding bodies at admission.
    pub fn decode(bytes: &[u8], budget: &Debit<'_>) -> DecodeResult<Self> {
        let mut input = Read::new(bytes, MAGIC, budget)?;
        if u16::read(&mut input)? != NORMAL_FORM {
            return Err(DecodeError::Unsupported(
                "recipe normal-form version. Republish from source",
            ));
        }
        let mut previous = None;
        let count = input.count()?;
        let exports = input.read_vec(count, |input| {
            let at = input.remaining();
            let name: String = Wire::read(input)?;
            if name.is_empty() {
                return Err(invalid("empty export name"));
            }
            let end = at.len() - input.remaining().len();
            let bytes = &at[end - name.len()..end];
            if previous.replace(bytes).is_some_and(|prev| prev > bytes) {
                return Err(invalid("unordered exports"));
            }
            let role = Role::decode(input)?;
            Ok(Export {
                name,
                role,
                identity: Wire::read(input)?,
                address: Wire::read(input)?,
                signature: Wire::read(input)?,
            })
        })?;
        let mut prev = None;
        let count = input.count()?;
        let groups = input.read_vec(count, |input| {
            let object = ObjectRef::decode(input)?;
            ordered(&mut prev, object.hash, "unordered group references")?;
            Ok(object)
        })?;
        let mut prev = None;
        let count = input.count()?;
        let mut loose = groups.iter().peekable();
        let inline_groups = input.read_vec(count, |input| {
            let hash: ContentHash = Wire::read(input)?;
            ordered(&mut prev, hash, "unordered inline group references")?;
            while loose.next_if(|g| g.hash < hash).is_some() {}
            if loose.peek().is_some_and(|g| g.hash == hash) {
                return Err(invalid("duplicate group hash across loose and inline"));
            }
            input.charge_members(1)?;
            let start = input.remaining();
            let body: ContentHash = Wire::read(input)?;
            let slot_count = input.count()?;
            input.charge_slots(slot_count)?;
            let slots = input.read_vec(slot_count, |input| {
                let slot = Binding::decode(input)?;
                if matches!(slot, Binding::Internal(_)) {
                    return Err(invalid("inline group may not carry internal binding"));
                }
                Ok(slot)
            })?;
            let member = &start[..start.len() - input.remaining().len()];
            if Group::inline_hash(member) != hash {
                return Err(invalid("inline group hash mismatch"));
            }
            Ok(InlineGroup { hash, body, slots })
        })?;
        let mut prev = None;
        let count = input.count()?;
        let packs = input.read_vec(count, |input| {
            let object = ObjectRef::decode(input)?;
            ordered(&mut prev, object.hash, "unordered pack references")?;
            Ok(object)
        })?;
        let mut prev = None;
        let count = input.count()?;
        let bodies = input.read_vec(count, |input| {
            let body = ObjectRef::decode(input)?;
            ordered(&mut prev, body.hash, "unordered body references")?;
            let annex = ObjectRef::decode(input)?;
            let raw_pack = input.unsigned()?;
            let pack = if raw_pack == 0 {
                None
            } else {
                let index = u32::try_from(raw_pack - 1)
                    .map_err(|_| invalid("body pack index exceeds u32"))?;
                if (index as usize) >= packs.len() {
                    return Err(invalid("body pack index out of range"));
                }
                Some(index)
            };
            Ok(BodyRef { body, annex, pack })
        })?;
        let mut prev: Option<std::sync::Arc<str>> = None;
        let count = input.count()?;
        let sources = input.read_vec(count, |input| {
            let path: std::sync::Arc<str> = String::read(input)?.into();
            if path.is_empty() || prev.as_deref().is_some_and(|prior| prior >= &*path) {
                return Err(invalid("unordered source rows"));
            }
            prev = Some(path.clone());
            Ok(SourceRow {
                path,
                digest: Wire::read(input)?,
            })
        })?;
        let mut prev = None;
        let count = input.count()?;
        let values = input.read_vec(count, |input| {
            let object = ObjectRef::decode(input)?;
            ordered(&mut prev, object.hash, "unordered value references")?;
            Ok(object)
        })?;
        let mut prev = None;
        let count = input.count()?;
        let foreign_modules =
            input.read_vec(count, |input| ForeignLeaf::decode(input, &mut prev))?;
        let mut prev = None;
        let count = input.count()?;
        let foreign_archives = input.read_vec(count, |input| {
            let object = ObjectRef::decode(input)?;
            ordered(&mut prev, object.hash, "unordered foreign archives")?;
            Ok(object)
        })?;
        let root_reaches_native = bool::read(&mut input)?;
        let mut prev_opaque: Option<&[u8]> = None;
        let count = input.count()?;
        let opaque_spawns = input.read_vec(count, |input| {
            let start = input.remaining();
            let identity: Identity = Wire::read(input)?;
            let frame = &start[..start.len() - input.remaining().len()];
            ordered(&mut prev_opaque, frame, "unordered opaque spawns")?;
            Ok(identity)
        })?;
        let mut prev: Option<PackageId> = None;
        let count = input.count()?;
        let toolchain = input.read_vec(count, |input| {
            let package = PackageId {
                name: Wire::read(input)?,
                version: Wire::read(input)?,
            };
            let version = &package.version;
            if package.name.is_empty()
                || version.is_empty()
                || !version.bytes().all(|b| b.is_ascii_digit())
                || (version.len() > 1 && version.starts_with('0'))
            {
                return Err(invalid("invalid toolchain package"));
            }
            if prev.as_ref().is_some_and(|prior| *prior >= package) {
                return Err(invalid("unordered toolchain packages"));
            }
            prev = Some(package.clone());
            Ok(package)
        })?;
        let mut previous = None;
        let count = input.count()?;
        let prepared = input.read_vec(count, |input| {
            let digest = ContentHash::read(input)?;
            ordered(&mut previous, digest, "unordered prepared library inputs")?;
            Ok(digest)
        })?;
        let backend = match u8::read(&mut input)? {
            0 => Backend::Cranelift,
            1 => Backend::Llvm,
            _ => return Err(invalid("unknown recipe backend tag")),
        };
        let target = Wire::read(&mut input)?;
        let root_limit = Wire::read(&mut input)?;
        let n_place = Wire::read(&mut input)?;
        let exit_status = Wire::read(&mut input)?;
        let accepts_place_links = Wire::read(&mut input)?;
        let mut prev = None;
        let count = input.count()?;
        let grants = input.read_vec(count, |input| {
            let ordinal = input.index()?;
            ordered(&mut prev, ordinal, "unordered grant ordinals")?;
            let kind = GrantKind::from_tag(u8::read(input)?)
                .ok_or_else(|| invalid("unknown grant kind tag"))?;
            let values: Vec<String> = Wire::read(input)?;
            if kind == GrantKind::Loader
                && !matches!(values.as_slice(), [pool] if hirsel_core_ids::launch::valid_pool_name(pool))
            {
                return Err(invalid("a Loader grant takes one pool name"));
            }
            if kind == GrantKind::ChildCall && !matches!(values.as_slice(), [class,entry] if !class.is_empty() && hirsel_core_ids::launch::valid_hub_entry(entry)) {
                return Err(invalid("a ChildCall grant takes a class and entry name"));
            }
            if kind == GrantKind::Hub && !values.is_empty()
                && !matches!(values.as_slice(), [name] if hirsel_core_ids::launch::valid_hub_entry(name))
            {
                return Err(invalid("a Hub grant takes one entry name"));
            }
            let archive = if kind == GrantKind::Foreign {
                let [interface] = values.as_slice() else {
                    return Err(invalid("a Foreign grant takes one interface"));
                };
                if interface.is_empty() {
                    return Err(invalid("a Foreign grant takes one interface"));
                }
                bool::read(input)?
                    .then(|| ObjectRef::decode(input))
                    .transpose()?
            } else {
                None
            };
            let policy = if kind == GrantKind::Exec && !values.is_empty() {
                let [file, names @ ..] = values.as_slice() else {
                    return Err(invalid("invalid Exec launch request"));
                };
                if file.is_empty()
                    || file.contains('\0')
                    || names.is_empty()
                    || names
                        .iter()
                        .any(|name| name.is_empty() || name.contains([' ', ',', '\0']))
                {
                    return Err(invalid("invalid Exec launch request"));
                }
                Some(ContentHash::read(input)?)
            } else {
                None
            };
            Ok(GrantBinding {
                ordinal,
                kind,
                values,
                archive,
                policy,
            })
        })?;
        let sizing = match u8::read(&mut input)? {
            0 => None,
            1 => {
                let size = usize::try_from(input.unsigned()?)
                    .map_err(|_| invalid("invalid sizing evidence length"))?;
                if size > hirsel_core_ids::launch::MAX_SIZING_EVIDENCE {
                    return Err(invalid("sizing evidence exceeds its byte bound"));
                }
                input.budget.charge_bytes(size)?;
                Some(input.take(size)?.to_vec())
            }
            _ => return Err(invalid("invalid sizing evidence option")),
        };
        input.end()?;
        Ok(Self {
            exports,
            groups,
            inline_groups,
            packs,
            bodies,
            sources,
            values,
            foreign_modules,
            foreign_archives,
            root_reaches_native,
            opaque_spawns,
            toolchain,
            prepared,
            launch: Launch {
                backend,
                target,
                root_limit,
                n_place,
                exit_status,
                accepts_place_links,
                sizing,
                grants,
            },
        })
    }
}

mod contained;
pub mod guest_import;
#[cfg(test)]
mod tests;
pub use contained::{
    CONTAINED_IMPORTS_ABI, CONTAINED_IMPORTS_METER, CONTAINED_IMPORTS_VERSION, ContainedImport,
    ContainedImports,
};
