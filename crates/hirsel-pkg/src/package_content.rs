use crate::package_dir::{module_path, path_rule};
use crate::package_manifest::name::{self as names, Version};
use bytes::Bytes;
use hirsel_bundled::TOOLCHAIN;
use hirsel_core_ids::hirsel_version::{Core, HirselVersion};
use hirsel_core_ids::{ContentHash, PackageId, Sha256Digest};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const CONTENT_LIMIT: usize = 64 << 20;
pub const ARCHIVE_LIMIT_MIB: usize = 512;
pub const ARCHIVE_LIMIT: usize = ARCHIVE_LIMIT_MIB << 20;
const FILE_LIMIT: usize = 65_536;
pub const PACKAGE_LIMIT: usize = 4096;
mod archive;
pub(crate) use archive::archive_file;
pub use archive::{LockArchive, frame_encoder, frame_reader_bytes};
pub const CHARGE: &str = "charge-v1";

pub fn toolchain_major(name: &str) -> Option<u32> {
    TOOLCHAIN
        .iter()
        .find(|((supplied, _), _)| *supplied == name)
        .map(|((_, major), _)| *major)
}

/// The bindings of a toolchain package: to another toolchain package, with no root, or to a
/// published package at the root the toolchain pins. None for an identity the toolchain does
/// not supply.
pub fn toolchain_bindings(id: &Id) -> Option<BTreeMap<Id, Option<Root>>> {
    let (_, bound) = TOOLCHAIN
        .iter()
        .find(|(package, _)| *package == (id.name.as_str(), id.major))?;
    Some(
        bound
            .iter()
            .map(|&(name, major, pin)| {
                (
                    Id {
                        name: name.into(),
                        major,
                    },
                    pin.map(Root),
                )
            })
            .collect(),
    )
}

/// The toolchain packages, other than std, that `bound` reaches through toolchain bindings,
/// `bound` included. Stop at identities the workspace supplies from source.
pub fn toolchain_closure<'a>(
    bound: impl IntoIterator<Item = &'a Id>,
    source_member: impl Fn(&Id) -> bool,
) -> BTreeSet<Id> {
    let mut closure = BTreeSet::new();
    let mut pending: Vec<Id> = bound.into_iter().cloned().collect();
    while let Some(id) = pending.pop() {
        if id.name == "std" || source_member(&id) || !closure.insert(id.clone()) {
            continue;
        }
        if let Some(bindings) = toolchain_bindings(&id) {
            pending.extend(
                bindings
                    .into_iter()
                    .filter_map(|(id, pin)| pin.is_none().then_some(id)),
            );
        }
    }
    closure
}

/// The published packages the toolchain packages of `closure` pin, each at its pinned root.
pub fn toolchain_pins(closure: &BTreeSet<Id>) -> BTreeSet<(Id, Root)> {
    closure
        .iter()
        .flat_map(|id| toolchain_bindings(id).unwrap_or_default())
        .filter_map(|(id, pin)| Some((id, pin?)))
        .collect()
}

pub fn is_vendored(root: Root) -> bool {
    hirsel_bundled::PINNED
        .iter()
        .any(|(pinned, _)| *pinned == root.0)
}

/// The `C` of `root` from the toolchain's vendored store, which the toolchain build checked
/// against its name: a pinned package and everything it binds.
pub fn vendored(root: Root) -> Option<Result<Library, String>> {
    let (_, encoded) = hirsel_bundled::PINNED
        .iter()
        .find(|(pinned, _)| *pinned == root.0)?;
    let encoded = Bytes::from_static(encoded);
    Some(
        Content::decode_as(&encoded, false)
            .map(|content| Library { content, encoded })
            .map_err(|error| format!("the toolchain's vendored {root}: {error}")),
    )
}

/// The root the toolchain's vendored store records for the git source whose spelling has
/// `digest`: the root its verified fetch packed to when the store was vendored.
pub fn vendored_record(digest: [u8; 32]) -> Option<Root> {
    hirsel_bundled::PINNED_RECORDS
        .iter()
        .find(|(source, _)| *source == digest)
        .map(|(_, root)| Root(*root))
}

/// What the toolchain supplies to packages binding `bound` through toolchain bindings: the
/// toolchain packages they reach, and the published packages those pin with everything the
/// pinned ones bind, from the vendored store. A toolchain binding of a pinned package reaches
/// further toolchain packages.
pub fn toolchain_supply(
    mut bound: Vec<Id>,
) -> Result<(BTreeSet<Id>, BTreeMap<Root, Library>), String> {
    let mut pinned = BTreeMap::new();
    loop {
        let toolchain = toolchain_closure(&bound, |_| false);
        let mut pending: Vec<Root> = toolchain_pins(&toolchain)
            .into_iter()
            .map(|(_, root)| root)
            .collect();
        while let Some(root) = pending.pop() {
            if pinned.contains_key(&root) {
                continue;
            }
            let library: Library = vendored(root)
                .ok_or_else(|| format!("the toolchain pins {root} but does not vendor it"))??;
            pending.extend(library.content.edges().into_values().flatten());
            pinned.insert(root, library);
        }
        let more: Vec<Id> = pinned
            .values()
            .flat_map(|library| library.content.edges())
            .filter_map(|(id, root)| root.is_none().then_some(id))
            .filter(|id| !bound.contains(id))
            .collect();
        if more.is_empty() {
            return Ok((toolchain, pinned));
        }
        bound.extend(more);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id {
    pub name: String,
    pub major: u32,
}

impl Id {
    pub fn compiler_id(&self) -> PackageId {
        PackageId {
            name: self.name.clone(),
            version: self.major.to_string(),
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.name, self.major)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct Root(pub [u8; 32]);

impl From<[u8; 32]> for Root {
    fn from(value: [u8; 32]) -> Self {
        Self(value)
    }
}

impl Root {
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = Self::hasher(bytes.len());
        hash.update(bytes);
        Self::finish(hash)
    }

    fn hasher(length: usize) -> ring::digest::Context {
        const DOMAIN: &[u8] = b"hirsel.library-root.v1";
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(&(DOMAIN.len() as u64).to_le_bytes());
        hash.update(DOMAIN);
        hash.update(&(length as u64).to_le_bytes());
        hash
    }

    fn finish(hash: ring::digest::Context) -> Self {
        Self(hash.finish().as_ref().try_into().expect("SHA-256 digest"))
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(Self(hirsel_core_ids::hex::decode_lower_32(
            text.strip_prefix("sha256:")?,
        )?))
    }
}

impl fmt::Display for Root {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha256:{}", ContentHash(self.0))
    }
}

/// Canonical library content's encoding version (packages section 1). Version 5
/// carries each native foreign module's thread declaration and each archive row's
/// declared system libraries.
pub const CONTENT_VERSION: u64 = 5;

/// The first Hirsel that reads [`CONTENT_VERSION`]: `pack` refuses a member whose
/// minimum is below it (MIN-6), so an older Hirsel meeting this encoding always
/// reports the unsatisfied minimum rather than an unknown version.
pub const fn encoding_first_reader() -> Core {
    Core::new(0, 5, 0)
}

/// Refuse a package declaration that promises compatibility with an earlier reader.
pub fn check_encoding_minimum(declared: Core, manifest: &std::path::Path) -> Result<(), String> {
    let first = encoding_first_reader();
    if declared != Core::LOCAL && declared < first {
        return Err(format!(
            "{}: min_hirsel: this Hirsel writes package encoding {CONTENT_VERSION}, which Hirsel {first} first reads; declare at least \"{first}\"",
            manifest.display(),
        ));
    }
    Ok(())
}

/// How a binding of `C` binds its dependency (packages section 1, item 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Tag 0: the toolchain supplies the package.
    Toolchain,
    /// Tag 1: exactly this root.
    Exact(Root),
    /// Tag 2: this tested root, or a root of the identity at least `MAJOR.minor.patch`.
    Floor {
        tested: Root,
        minor: u32,
        patch: u32,
    },
}

impl Binding {
    /// The root the binding was checked against; none for a toolchain package.
    pub fn root(&self) -> Option<Root> {
        match *self {
            Self::Toolchain => None,
            Self::Exact(root) | Self::Floor { tested: root, .. } => Some(root),
        }
    }
}

#[derive(Clone)]
pub struct Source {
    pub module: Vec<String>,
    pub bytes: Bytes,
}

pub use hirsel_core_resolve::{
    ForeignArchiveCapture as ArchiveRow, ForeignCode, ForeignModuleCapture as ForeignModule,
};

pub fn archive_digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Clone)]
pub struct Content {
    pub id: Id,
    pub version: Version,
    /// The package's minimum Hirsel (MIN-1); `0.0.0` for a toolchain package, which
    /// declares none.
    pub min_hirsel: Core,
    /// Each binding by its alias.
    pub bindings: BTreeMap<String, (Id, Binding)>,
    pub files: BTreeMap<String, Source>,
    pub foreign: BTreeMap<Vec<String>, ForeignModule>,
}

pub struct ContentInventory<'a>(&'a Content);

impl Content {
    /// The identities the bindings bind, each with the root it was checked against. Two
    /// aliases of one identity are one edge.
    pub fn edges(&self) -> BTreeMap<Id, Option<Root>> {
        self.bindings
            .values()
            .map(|(id, binding)| (id.clone(), binding.root()))
            .collect()
    }

    pub fn inventory(&self) -> Result<ContentInventory<'_>, String> {
        let mut count = source_count(self.files.len())?;
        for module in self.foreign.values() {
            count = add_files(count, module.archives().map_or(1, BTreeMap::len))?;
        }
        Ok(ContentInventory(self))
    }

    pub fn foreign_stamp(&self) -> ContentHash {
        ContentHash::of_parts_stream("hirsel.foreign-stamp.v1", |hash| {
            let mut part =
                |bytes: &[u8]| hash.part_with(bytes.len() as u64, |writer| writer.write_all(bytes));
            part(&(self.foreign.len() as u64).to_le_bytes())?;
            for (module, foreign) in &self.foreign {
                part(&(module.len() as u64).to_le_bytes())?;
                for component in module {
                    part(component.as_bytes())?;
                }
                part(foreign.symbols.as_bytes())?;
                match &foreign.code {
                    ForeignCode::Native { thread, archives } => {
                        part(&[0])?;
                        part(&[*thread as u8])?;
                        part(&(archives.len() as u64).to_le_bytes())?;
                        for (target, row) in archives {
                            part(target.as_bytes())?;
                            part(&row.pin.0)?;
                            part(&(row.system.len() as u64).to_le_bytes())?;
                            for library in &row.system {
                                part(library.as_bytes())?;
                            }
                            part(&(row.bytes.len() as u64).to_le_bytes())?;
                            part(&archive_digest(&row.bytes))?;
                        }
                    }
                    ForeignCode::Wasm(row) => {
                        part(&[1])?;
                        part(&row.pin.0)?;
                        part(&(row.bytes.len() as u64).to_le_bytes())?;
                        part(&archive_digest(&row.bytes))?;
                    }
                }
            }
            Ok(())
        })
        .unwrap()
    }

    /// Decodes `C` as the running toolchain reads it, admitting a toolchain package's own
    /// bare name when `toolchain` is set: the toolchain's installed archives and
    /// `hirsel pack` of a toolchain package's manifest, which section 2 lets carry a
    /// bare name.
    pub fn decode_as(bytes: &Bytes, toolchain: bool) -> Result<Self, String> {
        let running = crate::installed::running_version().map_err(|error| error.to_string())?;
        Self::decode_for(bytes, toolchain, running)
    }

    /// The minimum `bytes` declares when `running` does not satisfy it: the refusal that
    /// `decode_for` makes first (MIN-3), as a value for a caller that reports it apart.
    pub fn unsatisfied_minimum(bytes: &Bytes, running: &HirselVersion) -> Option<Core> {
        let mut input = Reader::new(bytes, CONTENT_LIMIT).ok()?;
        let (_, minimum) = leading_items(&mut input).ok()?;
        (!running.satisfies(minimum)).then_some(minimum)
    }

    /// The identity prefix of a known encoding, useful to name the subject of a
    /// minimum refusal without interpreting any of its bindings or source bytes.
    pub fn minimum_subject(bytes: &Bytes) -> Option<(Id, Version)> {
        let mut input = Reader::new(bytes, CONTENT_LIMIT).ok()?;
        let (encoding, _) = leading_items(&mut input).ok()?;
        if encoding != CONTENT_VERSION {
            return None;
        }
        let name = input.text().ok()?;
        if !names::scoped(name) {
            return None;
        }
        let mut number = || input.number(u32::MAX as u64).ok().map(|n| n as u32);
        let (major, minor, patch) = (number()?, number()?, number()?);
        let pre = input.text().ok()?;
        if !pre.is_empty() && !names::prerelease(pre) {
            return None;
        }
        Some((
            Id {
                name: name.to_owned(),
                major,
            },
            Version {
                major,
                minor,
                patch,
                pre: pre.to_owned(),
            },
        ))
    }

    /// `decode_as` as the toolchain `running` reads it. Items 1 and 2 come first, and
    /// decide in order (MIN-3): an encoding version below 5 is unknown; a minimum
    /// `running` does not satisfy is refused whatever follows it; a later encoding
    /// is unknown.
    pub fn decode_for(
        bytes: &Bytes,
        toolchain: bool,
        running: &HirselVersion,
    ) -> Result<Self, String> {
        let mut input = Reader::new(bytes, CONTENT_LIMIT)?;
        let (version, min_hirsel) = leading_items(&mut input)?;
        if !running.satisfies(min_hirsel) {
            return Err(format!(
                "requires Hirsel {min_hirsel} or later; this is Hirsel {running}"
            ));
        }
        if version != CONTENT_VERSION {
            return Err(format!("unknown version {version}"));
        }
        let name = input.text()?.to_owned();
        let bare = !names::scoped(&name);
        if bare && !(toolchain && toolchain_major(&name).is_some()) {
            return Err(format!("bad package name {name:?}"));
        }
        // A toolchain package declares no minimum and carries 0.0.0; every other
        // package's is at least the base (MIN-1).
        if bare != (min_hirsel == Core::LOCAL) || !bare && min_hirsel < Core::minimum_base() {
            return Err(format!("bad minimum {min_hirsel}"));
        }
        let major = input.number(u32::MAX as u64)? as u32;
        let minor = input.number(u32::MAX as u64)? as u32;
        let patch = input.number(u32::MAX as u64)? as u32;
        let pre = input.text()?.to_owned();
        let version = Version {
            major,
            minor,
            patch,
            pre,
        };
        if !version.pre.is_empty() && !names::prerelease(&version.pre) {
            return Err(format!("bad version {:?}", version.to_string()));
        }
        let id = Id { name, major };
        let charge = input.text()?;
        if charge != CHARGE {
            return Err(format!("unknown charge policy {charge:?}"));
        }
        let mut bindings: BTreeMap<String, (Id, Binding)> = BTreeMap::new();
        let mut identities: BTreeMap<Id, Binding> = BTreeMap::new();
        for _ in 0..input.count()? {
            let alias = input.text()?.to_owned();
            if !names::alias(&alias) {
                return Err(format!("bad alias {alias:?}"));
            }
            ordered(
                bindings.last_key_value().map(|(key, _)| key),
                &alias,
                "bindings",
                &alias,
            )?;
            let name = input.text()?.to_owned();
            if name != "core" && !names::scoped(&name) && toolchain_major(&name).is_none() {
                return Err(format!("bad package name {name:?}"));
            }
            let bound = Id {
                name,
                major: input.number(u32::MAX as u64)? as u32,
            };
            let refused = || format!("bad binding {alias} = {bound}");
            let bare = !names::scoped(&bound.name);
            if bound.name == "core" || bound == id {
                return Err(refused());
            }
            let binding = match input.number(u64::MAX)? {
                0 if toolchain_major(&bound.name) == Some(bound.major) => Binding::Toolchain,
                1 if !bare => Binding::Exact(Root(input.digest()?)),
                2 if !bare => Binding::Floor {
                    tested: Root(input.digest()?),
                    minor: input.number(u32::MAX as u64)? as u32,
                    patch: input.number(u32::MAX as u64)? as u32,
                },
                _ => return Err(refused()),
            };
            if identities
                .insert(bound.clone(), binding)
                .is_some_and(|earlier| earlier != binding)
            {
                return Err(format!("bindings of {bound} differ"));
            }
            bindings.insert(alias, (bound, binding));
        }
        let mut files = BTreeMap::new();
        let mut paths = PathTree::default();
        let mut modules = BTreeMap::new();
        let mut count = source_count(input.count()?)?;
        for _ in 0..count {
            let path = input.text()?.to_owned();
            ordered(
                files.last_key_value().map(|(key, _)| key),
                &path,
                "files",
                &path,
            )?;
            admit_path(&mut paths, &path, ".hirsel")?;
            let module = input.module()?;
            *modules.entry(module.clone()).or_insert(0usize) += 1;
            let bytes = bytes.slice_ref(input.frame()?);
            files.insert(path, Source { module, bytes });
        }
        let mut foreign = BTreeMap::new();
        let mut prefixes = BTreeSet::new();
        for _ in 0..input.count()? {
            let module = input.module()?;
            let name = module.join(".");
            ordered(
                foreign.last_key_value().map(|(key, _)| key),
                &module,
                "foreign modules",
                &name,
            )?;
            let files = modules.get(&module).copied().unwrap_or(0);
            if files != 1 {
                return Err(format!("foreign module {name} is formed by {files} files"));
            }
            let symbols = input.text()?.to_owned();
            if !symbol_prefix(&symbols) || !prefixes.insert(symbols.clone()) {
                return Err(format!("bad symbol prefix {symbols:?} of {name}"));
            }
            let code = match input.number(1)? {
                0 => {
                    let thread = hirsel_core_ids::ForeignThread::from_byte(input.number(2)? as u8)
                        .expect("validated 0..=2");
                    let rows = input.count()?;
                    count = add_files(count, rows)?;
                    let mut archives = BTreeMap::new();
                    for _ in 0..rows {
                        let target = input.text()?.to_owned();
                        ordered(
                            archives.last_key_value().map(|(key, _)| key),
                            &target,
                            "archive rows",
                            &target,
                        )?;
                        if !target_name(&target) {
                            return Err(format!("bad target {target:?} of {name}"));
                        }
                        let path = input.text()?.to_owned();
                        admit_path(&mut paths, &path, ".a")?;
                        let pin = Sha256Digest(input.digest()?);
                        let system_count = input.count()?;
                        let mut system = Vec::with_capacity(system_count.min(64));
                        for _ in 0..system_count {
                            let library = input.text()?.to_owned();
                            ordered(system.last(), &library, "system libraries", &library)?;
                            crate::system_libraries::admit(
                                &target,
                                &library,
                                (!bare).then_some(min_hirsel),
                                &name,
                            )?;
                            system.push(library);
                        }
                        let bytes = input.frame()?.into();
                        let row = ArchiveRow {
                            path,
                            pin,
                            system,
                            bytes,
                        };
                        if archive_digest(&row.bytes) != pin.0 {
                            return Err(format!(
                                "archive {:?} of {name} for {target} does not match its pin",
                                row.path
                            ));
                        }
                        archives.insert(target, row);
                    }
                    ForeignCode::Native { thread, archives }
                }
                _ => {
                    count = add_files(count, 1)?;
                    let path = input.text()?.to_owned();
                    admit_path(&mut paths, &path, ".wasm")?;
                    let pin = Sha256Digest(input.digest()?);
                    let bytes = input.frame()?.into();
                    let row = ArchiveRow {
                        path,
                        pin,
                        system: Vec::new(),
                        bytes,
                    };
                    if archive_digest(&row.bytes) != pin.0 {
                        return Err(format!(
                            "module {:?} of {name} does not match its pin",
                            row.path
                        ));
                    }
                    ForeignCode::Wasm(row)
                }
            };
            foreign.insert(module, ForeignModule { symbols, code });
        }
        input.end()?;
        Ok(Self {
            id,
            version,
            min_hirsel,
            bindings,
            files,
            foreign,
        })
    }
}

impl ContentInventory<'_> {
    pub fn encode(self) -> Result<(Root, Vec<u8>), String> {
        let content = self.0;
        let mut out = Writer::new(CONTENT_LIMIT);
        out.number(CONTENT_VERSION as usize);
        out.number(content.min_hirsel.major as usize);
        out.number(content.min_hirsel.minor as usize);
        out.number(content.min_hirsel.patch as usize);
        out.text(&content.id.name);
        out.number(content.version.major as usize);
        out.number(content.version.minor as usize);
        out.number(content.version.patch as usize);
        out.text(&content.version.pre);
        out.text(CHARGE);
        out.number(content.bindings.len());
        for (alias, (bound, binding)) in &content.bindings {
            out.text(alias);
            out.text(&bound.name);
            out.number(bound.major as usize);
            match binding {
                Binding::Toolchain => out.number(0),
                Binding::Exact(root) => {
                    out.number(1);
                    out.raw(&root.0);
                }
                Binding::Floor {
                    tested,
                    minor,
                    patch,
                } => {
                    out.number(2);
                    out.raw(&tested.0);
                    out.number(*minor as usize);
                    out.number(*patch as usize);
                }
            }
        }
        out.number(content.files.len());
        for (path, file) in &content.files {
            out.text(path);
            out.module(&file.module);
            out.frame(&file.bytes);
        }
        out.number(content.foreign.len());
        for (module, foreign) in &content.foreign {
            out.module(module);
            out.text(&foreign.symbols);
            match &foreign.code {
                ForeignCode::Native { thread, archives } => {
                    out.number(0);
                    out.raw(&[*thread as u8]);
                    out.number(archives.len());
                    for (target, row) in archives {
                        out.text(target);
                        out.text(&row.path);
                        out.raw(&row.pin.0);
                        out.number(row.system.len());
                        for library in &row.system {
                            out.text(library);
                        }
                        out.frame(&row.bytes);
                    }
                }
                ForeignCode::Wasm(row) => {
                    out.number(1);
                    out.text(&row.path);
                    out.raw(&row.pin.0);
                    out.frame(&row.bytes);
                }
            }
        }
        let encoded = out.finish()?;
        Ok((Root::of(&encoded), encoded))
    }
}

fn ordered<T: Ord>(
    previous: Option<&T>,
    current: &T,
    part: &str,
    item: &dyn fmt::Display,
) -> Result<(), String> {
    if previous.is_some_and(|last| last >= current) {
        return Err(format!("{part} out of order at {item}"));
    }
    Ok(())
}

pub fn symbol_prefix(text: &str) -> bool {
    let mut bytes = text.bytes();
    text.len() <= 32
        && bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn target_name(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}

fn source_count(files: usize) -> Result<usize, String> {
    if files == 0 {
        return Err("no files".into());
    }
    add_files(0, files)
}

fn add_files(count: usize, added: usize) -> Result<usize, String> {
    count
        .checked_add(added)
        .filter(|&total| total <= FILE_LIMIT)
        .ok_or_else(|| format!("over the limit of {FILE_LIMIT} files and archive rows"))
}

#[derive(Default)]
pub(crate) struct PathTree {
    // Each key is a folded component prefix. The first complete path that
    // introduced it supplies the spelling for any diagnostic.
    prefixes: BTreeMap<String, (String, String, bool)>,
}

impl PathTree {
    pub fn insert(&mut self, path: &str) -> Result<(), String> {
        let mut prefix = String::new();
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&component.to_ascii_lowercase());
            let file = components.peek().is_none();
            if let Some((spelling, first, prior_file)) = self.prefixes.get(&prefix) {
                match (*prior_file, file) {
                    (true, true) if path == first => {
                        return Err(format!("{path:?} is named twice"));
                    }
                    (true, true) => {
                        return Err(format!("{first:?} and {path:?} differ only in case"));
                    }
                    (true, false) => {
                        return Err(format!(
                            "{first:?} is a file and also a directory of {path:?}"
                        ));
                    }
                    (false, true) => {
                        return Err(format!(
                            "{path:?} is a file and also a directory of {first:?}"
                        ));
                    }
                    (false, false) if spelling != component => {
                        return Err(format!(
                            "{first:?} and {path:?} spell directory {spelling:?} differently"
                        ));
                    }
                    _ => {}
                }
            } else {
                self.prefixes
                    .insert(prefix.clone(), (component.into(), path.into(), file));
            }
        }
        Ok(())
    }
}

fn admit_path(paths: &mut PathTree, path: &str, suffix: &str) -> Result<(), String> {
    path_rule(path, suffix)
        .and_then(|()| paths.insert(path))
        .map_err(|rule| format!("bad path {path:?}: {rule}"))
}

struct Writer {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl Writer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            exceeded: false,
        }
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.exceeded |= bytes.len() > self.limit - self.bytes.len();
        if !self.exceeded {
            self.bytes.extend_from_slice(bytes);
        }
    }

    fn number(&mut self, number: usize) {
        crate::publication_closure::write_number(number, |bytes| self.raw(bytes));
    }

    fn frame(&mut self, bytes: &[u8]) {
        self.number(bytes.len());
        self.raw(bytes);
    }

    fn text(&mut self, text: &str) {
        self.frame(text.as_bytes());
    }

    fn module(&mut self, parts: &[String]) {
        self.number(parts.len());
        for part in parts {
            self.text(part);
        }
    }

    fn finish(self) -> Result<Vec<u8>, String> {
        if self.exceeded {
            Err(format!("over the limit of {} bytes", self.limit))
        } else {
            Ok(self.bytes)
        }
    }
}

use crate::publication_closure::read_number;

/// Items 1 and 2 of `C`: an encoding version at least 4 and the minimum Hirsel.
fn leading_items(input: &mut Reader<'_>) -> Result<(u64, Core), String> {
    let version = input.number(u64::MAX)?;
    if version < CONTENT_VERSION {
        return Err(format!("unknown version {version}"));
    }
    let minimum = Core::new(
        input.number(u32::MAX as u64)? as u32,
        input.number(u32::MAX as u64)? as u32,
        input.number(u32::MAX as u64)? as u32,
    );
    Ok((version, minimum))
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], limit: usize) -> Result<Self, String> {
        if data.len() > limit {
            return Err(format!("over the limit of {limit} bytes"));
        }
        Ok(Self { data, offset: 0 })
    }

    fn raw(&mut self, len: usize) -> Result<&'a [u8], String> {
        if len > self.data.len() - self.offset {
            return Err(format!("truncated at {}", self.offset));
        }
        let start = self.offset;
        self.offset += len;
        Ok(&self.data[start..self.offset])
    }

    fn number(&mut self, max: u64) -> Result<u64, String> {
        read_number(self.offset, max, || Ok(self.raw(1)?[0]))
    }

    fn count(&mut self) -> Result<usize, String> {
        Ok(self.number(usize::MAX as u64)? as usize)
    }

    fn frame(&mut self) -> Result<&'a [u8], String> {
        let len = self.count()?;
        self.raw(len)
    }

    fn text(&mut self) -> Result<&'a str, String> {
        let len = self.count()?;
        let start = self.offset;
        let bytes = self.raw(len)?;
        std::str::from_utf8(bytes).map_err(|_| format!("bad text at byte {start}"))
    }

    fn module(&mut self) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        for _ in 0..self.count()? {
            parts.push(self.text()?.to_owned());
        }
        let name = parts.join(".");
        if module_path(&name).as_ref() != Some(&parts) {
            return Err(format!("bad path {name:?}: invalid module path"));
        }
        Ok(parts)
    }

    fn digest(&mut self) -> Result<[u8; 32], String> {
        Ok(self.raw(32)?.try_into().unwrap())
    }

    fn end(&self) -> Result<(), String> {
        if self.offset != self.data.len() {
            return Err(format!("trailing bytes at {}", self.offset));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Library {
    pub content: Content,
    pub encoded: Bytes,
}

pub struct PackageArchive {
    pub head: Root,
    pub entries: BTreeMap<Root, Library>,
    /// The head's authenticated publisher documents (G-51), outside every root.
    pub docs: Option<crate::package_docs::PackageDocs>,
}

impl PackageArchive {
    pub fn expect_root(&self, expected: &Id, pin: Root, source: &str) -> Result<(), String> {
        if self.head != pin {
            return Err(format!(
                "{expected}: {source} holds {}, but the binding pins {pin}",
                self.head
            ));
        }
        check_identity(expected, pin, &self.entries[&self.head].content.id)
    }
}

/// Derive the exact closure from the tested bindings, with no cache lookup.
pub fn check_library_closure(head: Root, entries: &BTreeMap<Root, Library>) -> Result<(), String> {
    use crate::publication_closure::ExactClosure;

    let head_entry = entries
        .get(&head)
        .ok_or_else(|| format!("missing root {head}"))?;
    let mut closure = ExactClosure::new(entries.keys().copied());
    closure.require(head);
    let head = &head_entry.content;
    let mut visiting = BTreeSet::from([&head.id]);
    let mut stack = vec![(head, head.bindings.values())];
    while let Some((binder, bindings)) = stack.last_mut() {
        let Some((id, binding)) = bindings.next() else {
            visiting.remove(&binder.id);
            stack.pop();
            continue;
        };
        let Some(root) = binding.root() else {
            continue;
        };
        let first = closure
            .require(root)
            .ok_or_else(|| format!("closure lacks {root}, which {} binds as {id}", binder.id))?;
        let child = &entries[&root].content;
        check_identity(id, root, &child.id)?;
        if visiting.contains(&child.id) {
            return Err(format!("dependency cycle involving {id}"));
        }
        if first {
            visiting.insert(&child.id);
            stack.push((child, child.bindings.values()));
        }
    }
    if let Some(extra) = closure.extra() {
        return Err(format!("closure holds {extra}, which nothing in it binds"));
    }
    Ok(())
}

pub fn check_identity(expected: &Id, root: Root, found: &Id) -> Result<(), String> {
    if expected != found {
        return Err(format!("{expected}: {root} is {found}"));
    }
    Ok(())
}

impl Binding {
    pub fn accepts(self, root: Root, version: &Version) -> bool {
        self.root() == Some(root)
            || matches!(self, Binding::Floor { minor, patch, .. }
            if version.pre.is_empty() && (version.minor, version.patch) >= (minor, patch)
                && (version.major != 0 || version.minor == minor))
    }
}
