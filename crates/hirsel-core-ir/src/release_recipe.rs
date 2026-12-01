//! Canonical release recipes, independent of the native toolchain.

use crate::Identity;
use crate::decode::{Debit, DecodeError, DecodeResult};
use crate::normal::{
    encode_identity, uleb,
    wire::{Read, Wire, invalid},
};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};

const MAGIC: &[u8] = b"HIRRECIP\0\x09\x00";
const NORMAL_FORM: u16 = crate::normal::VERSION;
pub const HASH_DOMAIN: &str = "hirsel.release-recipe.v9";

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectRef {
    pub hash: ContentHash,
    pub len: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BodyRef {
    pub body: ObjectRef,
    pub annex: ObjectRef,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignTarget {
    pub target: String,
    pub archive: ObjectRef,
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

/// FFI-16: a native module's archive table, or a contained module's one row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForeignCode {
    Native(Vec<ForeignTarget>),
    Wasm(ObjectRef),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Backend {
    Cranelift = 0,
    Llvm = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum GrantKind {
    Dir = 0,
    Net = 1,
    Clock = 2,
    Random = 3,
    Stdout = 4,
    Stderr = 5,
    Stdin = 6,
    Env = 7,
    Process = 8,
    Tasks = 9,
    Args = 10,
    Secret = 11,
    Foreign = 12,
    Exec = 13,
    Cred = 14,
    Compiler = 15,
    Loader = 16,
    Places = 17,
    Seed = 18,
    Telemetry = 19,
    /// The read side of every sink. No configuration names it: the host supplies it to
    /// the Telemetry Unit, the only entry that may declare it (CAP-11).
    TelemetrySource = 20,
}

impl GrantKind {
    const KINDS: [Self; 21] = [
        Self::Dir,
        Self::Net,
        Self::Clock,
        Self::Random,
        Self::Stdout,
        Self::Stderr,
        Self::Stdin,
        Self::Env,
        Self::Process,
        Self::Tasks,
        Self::Args,
        Self::Secret,
        Self::Foreign,
        Self::Exec,
        Self::Cred,
        Self::Compiler,
        Self::Loader,
        Self::Places,
        Self::Seed,
        Self::Telemetry,
        Self::TelemetrySource,
    ];

    pub fn from_tag(tag: u8) -> Option<Self> {
        Self::KINDS.get(usize::from(tag)).copied()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GrantBinding {
    pub ordinal: u32,
    pub kind: GrantKind,
    pub values: Vec<String>,
    /// For a Foreign binding, its interface's archive for the recipe target.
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
    fn encode(&self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&encode_identity(&self.identity));
        bytes.extend_from_slice(&self.address.0);
    }

    fn decode(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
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
    /// In strictly increasing hash order.
    pub groups: Vec<ObjectRef>,
    /// In strictly increasing body hash order.
    pub bodies: Vec<BodyRef>,
    /// The value objects of the computed constants the closure's constant
    /// slots bind (PROG-10), in strictly increasing object hash order.
    pub values: Vec<ObjectRef>,
    /// In strictly increasing order of the module identity encoding.
    pub foreign_modules: Vec<ForeignLeaf>,
    /// In strictly increasing order of raw SHA-256.
    pub foreign_archives: Vec<ObjectRef>,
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
    /// FFI-9 hashes these rows without their count or the selected target.
    pub fn encode_archive_rows(&self, bytes: &mut Vec<u8>) {
        for row in self.targets() {
            text(bytes, &row.target);
            row.archive.encode(bytes);
        }
    }

    /// A native module's archive rows; a contained module has none.
    pub fn targets(&self) -> &[ForeignTarget] {
        match &self.code {
            ForeignCode::Native(targets) => targets,
            ForeignCode::Wasm(_) => &[],
        }
    }

    /// A contained module's pinned bytes.
    pub fn wasm(&self) -> Option<ObjectRef> {
        match self.code {
            ForeignCode::Native(_) => None,
            ForeignCode::Wasm(module) => Some(module),
        }
    }

    fn encode(&self, bytes: &mut Vec<u8>) {
        text(bytes, &self.module.definition_identity());
        text(bytes, &self.symbols);
        match &self.code {
            ForeignCode::Native(targets) => {
                bytes.push(0);
                uleb(bytes, targets.len() as u64);
                self.encode_archive_rows(bytes);
            }
            ForeignCode::Wasm(module) => {
                bytes.push(1);
                module.encode(bytes);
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
            0 => ForeignCode::Native(Self::decode_targets(input)?),
            1 => ForeignCode::Wasm(ObjectRef::decode(input)?),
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
            Ok(ForeignTarget { target, archive })
        })
    }
}

impl Recipe {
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
        uleb(&mut bytes, self.bodies.len() as u64);
        for row in &self.bodies {
            row.body.encode(&mut bytes);
            row.annex.encode(&mut bytes);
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
        uleb(&mut bytes, launch.grants.len() as u64);
        for grant in &launch.grants {
            uleb(&mut bytes, u64::from(grant.ordinal));
            bytes.push(grant.kind as u8);
            uleb(&mut bytes, grant.values.len() as u64);
            for value in &grant.values {
                text(&mut bytes, value);
            }
            if grant.kind == GrantKind::Foreign {
                grant
                    .archive
                    .expect("a Foreign grant selects an archive")
                    .encode(&mut bytes);
            }
            if grant.kind == GrantKind::Exec && !grant.values.is_empty() {
                bytes.extend_from_slice(&grant.policy.expect("an Exec grant pins its policy").0);
            }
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
        let bodies = input.read_vec(count, |input| {
            let body = ObjectRef::decode(input)?;
            ordered(&mut prev, body.hash, "unordered body references")?;
            let annex = ObjectRef::decode(input)?;
            Ok(BodyRef { body, annex })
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
            let archive = if kind == GrantKind::Foreign {
                let [interface] = values.as_slice() else {
                    return Err(invalid("a Foreign grant takes one interface"));
                };
                if interface.is_empty() {
                    return Err(invalid("a Foreign grant takes one interface"));
                }
                Some(ObjectRef::decode(input)?)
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
        input.end()?;
        Ok(Self {
            exports,
            groups,
            bodies,
            values,
            foreign_modules,
            foreign_archives,
            toolchain,
            prepared,
            launch: Launch {
                backend,
                target,
                root_limit,
                n_place,
                exit_status,
                grants,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{DecodeBudget, DecodeLimit, DecodeLimits};
    use hirsel_core_ids::DefPath;

    #[test]
    fn release_recipe_canonical_frame() {
        let recipe = Recipe {
            exports: vec![Export::serve(
                Identity::plain(DefPath::from_full("app@1/main/main").unwrap()),
                ContentHash([1; 32]),
                ContentHash([11; 32]),
                Serve::Program,
            )],
            groups: vec![ObjectRef {
                hash: ContentHash([2; 32]),
                len: 300,
            }],
            bodies: vec![
                BodyRef {
                    body: ObjectRef {
                        hash: ContentHash([3; 32]),
                        len: 5,
                    },
                    annex: ObjectRef {
                        hash: ContentHash([4; 32]),
                        len: 6,
                    },
                },
                BodyRef {
                    body: ObjectRef {
                        hash: ContentHash([5; 32]),
                        len: 7,
                    },
                    annex: ObjectRef {
                        hash: ContentHash([6; 32]),
                        len: 8,
                    },
                },
            ],
            values: vec![ObjectRef {
                hash: ContentHash([9; 32]),
                len: 13,
            }],
            foreign_modules: vec![ForeignLeaf {
                module: DefPath::from_full("lib@1/native").unwrap(),
                symbols: "hfl_".into(),
                code: ForeignCode::Native(vec![ForeignTarget {
                    target: "target".into(),
                    archive: ObjectRef {
                        hash: ContentHash([7; 32]),
                        len: 11,
                    },
                }]),
                functions: vec![ForeignFunction {
                    identity: Identity::plain(DefPath::from_full("lib@1/native/open").unwrap()),
                    header: "fn()".into(),
                }],
            }],
            foreign_archives: vec![
                ObjectRef {
                    hash: ContentHash([7; 32]),
                    len: 11,
                },
                ObjectRef {
                    hash: ContentHash([8; 32]),
                    len: 12,
                },
            ],
            prepared: vec![ContentHash([12; 32])],
            toolchain: vec![
                PackageId {
                    name: "runner".into(),
                    version: "1".into(),
                },
                PackageId {
                    name: "store".into(),
                    version: "1".into(),
                },
            ],
            launch: Launch {
                backend: Backend::Cranelift,
                target: "target".into(),
                root_limit: 9,
                n_place: 10,
                exit_status: true,
                grants: vec![
                    GrantBinding {
                        ordinal: 2,
                        kind: GrantKind::Dir,
                        values: vec!["a".into(), "b".into()],
                        archive: None,
                        policy: None,
                    },
                    GrantBinding {
                        ordinal: 3,
                        kind: GrantKind::Foreign,
                        values: vec!["lib@1/wrapper/Audit".into()],
                        archive: Some(ObjectRef {
                            hash: ContentHash([8; 32]),
                            len: 12,
                        }),
                        policy: None,
                    },
                ],
            },
        };
        // Independent frame, including two-byte ULEB for the group's length.
        let mut bytes = b"HIRRECIP\0\x09\0".to_vec();
        let normal_form = bytes.len();
        bytes.extend_from_slice(&crate::normal::VERSION.to_le_bytes());
        bytes.extend_from_slice(b"\x01\x04main\0");
        let tag = bytes.len();
        bytes.extend_from_slice(b"\0\x0fapp@1/main/main\0\0");
        bytes.extend_from_slice(&[1; 32]);
        bytes.extend_from_slice(&[11; 32]);
        bytes.push(1);
        bytes.extend_from_slice(&[2; 32]);
        let length = bytes.len();
        bytes.extend_from_slice(&[0xac, 0x02, 2]);
        for (hash, size) in [(3, 5), (4, 6), (5, 7), (6, 8)] {
            bytes.extend_from_slice(&[hash; 32]);
            bytes.push(size);
        }
        bytes.push(1);
        bytes.extend_from_slice(&[9; 32]);
        bytes.push(13);
        bytes.extend_from_slice(b"\x01\x0clib@1/native\x04hfl_\0\x01\x06target");
        bytes.extend_from_slice(&[7; 32]);
        bytes.extend_from_slice(b"\x0b\x01\x11lib@1/native/open\0\0\x04fn()");
        bytes.push(2);
        for (hash, size) in [(7, 11), (8, 12)] {
            bytes.extend_from_slice(&[hash; 32]);
            bytes.push(size);
        }
        bytes.extend_from_slice(b"\x02\x06runner\x011\x05store\x011");
        bytes.push(1);
        bytes.extend_from_slice(&[12; 32]);
        bytes.extend_from_slice(b"\0\x06target");
        bytes.extend_from_slice(&9u64.to_le_bytes());
        bytes.extend_from_slice(&10u64.to_le_bytes());
        bytes.extend_from_slice(b"\x01\x02\x02\0\x02\x01a\x01b\x03\x0c\x01\x13lib@1/wrapper/Audit");
        bytes.extend_from_slice(&[8; 32]);
        bytes.push(12);
        let decode = |bytes: &[u8]| Recipe::decode(bytes, &Debit::unlimited());
        assert_eq!(recipe.encode(), bytes);
        assert_eq!(decode(&bytes), Ok(recipe.clone()));
        let mut obsolete_body = bytes.clone();
        obsolete_body[normal_form..normal_form + 2].copy_from_slice(&5u16.to_le_bytes());
        assert_eq!(
            decode(&obsolete_body),
            Err(DecodeError::Unsupported(
                "recipe normal-form version. Republish from source"
            ))
        );

        // Change only the Serve role data. Independently encode each private
        // member to catch field reordering as well as a dropped address.
        let mut placed = recipe.clone();
        let member = |name, value| MemberBinding {
            identity: Identity::plain(DefPath::from_full(name).unwrap()),
            address: ContentHash([value; 32]),
        };
        placed.exports[0].role = Role::Serve(Serve::Place(Box::new(Placement {
            registration: member("app@1/main/register", 21),
            schema: member("app@1/main/schema", 22),
            factory: member("app@1/main/factory", 23),
            activation: member("app@1/main/register$pack_place_bind", 24),
        })));
        let mut placement = vec![1];
        for (path, address) in [
            ("app@1/main/register", 21),
            ("app@1/main/schema", 22),
            ("app@1/main/factory", 23),
            ("app@1/main/register%24pack_place_bind", 24),
        ] {
            placement.push(path.len() as u8);
            placement.extend_from_slice(path.as_bytes());
            placement.extend_from_slice(&[0, 0]);
            placement.extend_from_slice(&[address; 32]);
        }
        let mut placed_bytes = bytes.clone();
        placed_bytes.splice(tag..=tag, placement);
        assert_eq!(placed.encode(), placed_bytes);
        assert_eq!(decode(&placed_bytes), Ok(placed));
        placed_bytes[tag] = 2;
        assert_eq!(
            decode(&placed_bytes),
            Err(DecodeError::Unsupported("Serve variant"))
        );

        // FFI-16: a contained leaf holds its module row in place of the table.
        let mut contained = recipe.clone();
        contained.foreign_modules[0].code = ForeignCode::Wasm(ObjectRef {
            hash: ContentHash([7; 32]),
            len: 11,
        });
        let table = b"hfl_\0\x01\x06target";
        let at = bytes.windows(table.len()).position(|w| w == table).unwrap() + 4;
        let mut wasm = bytes.clone();
        wasm.splice(at..at + 9, [1]);
        assert_eq!(contained.encode(), wasm);
        assert_eq!(decode(&wasm), Ok(contained));
        wasm[at] = 2;
        assert_eq!(decode(&wasm), Err(invalid("invalid foreign containment")));

        for obsolete in [4, 5, 6, 7, 8] {
            let mut retired = bytes.clone();
            retired[9] = obsolete;
            assert_eq!(
                decode(&retired),
                Err(DecodeError::Unsupported("code frame version"))
            );
        }
        let mut extra_archive = recipe.clone();
        extra_archive.foreign_archives.swap(0, 1);
        assert_eq!(
            decode(&extra_archive.encode()),
            Err(invalid("unordered foreign archives"))
        );

        let mut redundant = bytes.clone();
        redundant.splice(length..length + 2, [0xac, 0x82, 0x00]);
        assert_eq!(decode(&redundant), Err(invalid("invalid unsigned LEB128")));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(
            decode(&trailing),
            Err(invalid("trailing normal form bytes"))
        );

        let mut unordered = recipe.clone();
        unordered.toolchain.swap(0, 1);
        assert_eq!(
            decode(&unordered.encode()),
            Err(invalid("unordered toolchain packages"))
        );

        let mut duplicate = recipe;
        duplicate.bodies[1].body.hash = duplicate.bodies[0].body.hash;
        assert_eq!(
            decode(&duplicate.encode()),
            Err(invalid("unordered body references"))
        );
        let budget = DecodeBudget::new(DecodeLimits {
            bytes: 0,
            members: usize::MAX,
            slots: usize::MAX,
            depth: usize::MAX,
            deadline: None,
        });
        assert_eq!(
            Recipe::decode(&bytes, &budget.debit()),
            Err(DecodeError::Limit(DecodeLimit::Bytes))
        );
    }
}
