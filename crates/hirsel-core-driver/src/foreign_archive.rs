//! Validate a sealed archive's own objects before any use as a link input.
use crate::code_admission::AdmissionError;
use crate::code_store::ObjectKind;
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::decode::{Debit, DecodeBudget};
use hirsel_core_ir::release_recipe::{ForeignCode, ForeignLeaf, ForeignTarget, ObjectRef};
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignModuleCapture};
use object::read::archive::{ArchiveFile, ArchiveKind};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const AR: &[u8] = b"!<arch>\n";
const THIN: &[u8] = b"!<thin>\n";

pub(crate) mod contained;
mod elf;
mod imports;
pub mod late_load;
mod macho;
use imports::Import;

/// A sealed archive or module as the release recipe names it.
pub(crate) fn archive_ref(row: &ForeignArchiveCapture) -> ObjectRef {
    ObjectRef {
        hash: ContentHash(row.pin),
        len: row.bytes.len() as u64,
    }
}

/// The recipe's `Foreign` bindings that carry FFI-1's launch rules: a
/// binding whose pin is a contained module's gives no process authority, so
/// it needs no `--grant` approval and writes no `foreign:` line (FFI-14).
pub fn native_bindings(
    recipe: &hirsel_core_ir::release_recipe::Recipe,
) -> impl Iterator<Item = &hirsel_core_ir::release_recipe::GrantBinding> {
    let contained = |pin: ObjectRef| {
        let code = ForeignCode::Wasm(pin);
        recipe.foreign_modules.iter().any(|leaf| leaf.code == code)
    };
    recipe.launch.grants.iter().filter(move |grant| {
        grant.kind == hirsel_core_ids::launch::GrantKind::Foreign
            && !grant.archive.is_some_and(contained)
    })
}

/// A module's code as the release recipe records it: its thread declaration and
/// archives by target, or its one contained module (FFI-2, FFI-10).
pub(crate) fn recipe_code(capture: &ForeignModuleCapture) -> ForeignCode {
    match &capture.code {
        hirsel_core_resolve::ForeignCode::Native { thread, archives } => ForeignCode::Native {
            thread: *thread,
            targets: archives
                .iter()
                .map(|(target, row)| ForeignTarget {
                    target: target.clone(),
                    archive: archive_ref(row),
                    system: row.system.clone(),
                })
                .collect(),
        },
        hirsel_core_resolve::ForeignCode::Wasm(row) => ForeignCode::Wasm(archive_ref(row)),
    }
}

/// FFI-3: a linked module's archive for `target`, of its `archives`.
pub(crate) fn select<'a>(
    module: &DefPath,
    archives: &'a BTreeMap<String, ForeignArchiveCapture>,
    target: &str,
) -> Result<&'a ForeignArchiveCapture, AdmissionError> {
    archives.get(target).ok_or_else(|| {
        let targets = if archives.is_empty() {
            "none".into()
        } else {
            archives
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        AdmissionError::Refused(format!(
            "FFI-3: {} has no archive for target {target}; its archives are for {targets}",
            module
        ))
    })
}

pub(crate) struct SealedArchive {
    file: hirsel_host_tools::SealedFile,
    /// Its members are Mach-O objects, whose symbols carry a leading `_`.
    macho: bool,
    indexed: BTreeMap<Vec<u8>, IndexedSymbol>,
    members: Vec<Member>,
}

/// One sealed input per pin, with a separate selection for each module that
/// uses it. The first selection names the archive in collision diagnostics.
/// Beside them, each contained module's precompiled artifact by its pin
/// (FFI-15), which the entry object holds and no linker input does.
#[derive(Default)]
pub(crate) struct LinkArchives(
    BTreeMap<ContentHash, StagedArchive>,
    BTreeMap<ContentHash, Vec<u8>>,
);

struct StagedArchive {
    archive: SealedArchive,
    object: ObjectRef,
    rows: BTreeMap<DefPath, ArchiveRow>,
    late_load: late_load::ArchiveAudit,
}

struct ArchiveRow {
    path: Option<String>,
    system: Vec<String>,
}

impl LinkArchives {
    /// The budget for reading these archives' definitions, bounded by their listed lengths.
    pub(crate) fn listed_budget(&self) -> DecodeBudget {
        let len = self
            .0
            .values()
            .fold(0u64, |sum, staged| sum.saturating_add(staged.object.len));
        DecodeBudget::listed(usize::try_from(len).unwrap_or(usize::MAX))
    }

    pub(crate) fn link_recipe<'a>(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        recipe: &'a crate::tool_inputs::LinkRecipe,
        runtime: ContentHash,
        output: hirsel_core_layout::OutputKind,
    ) -> &'a crate::tool_inputs::LinkRecipe {
        if output == hirsel_core_layout::OutputKind::StaticLibrary
            || self.require_place_p3(compiler, recipe, runtime).is_err()
        {
            recipe.native_foreign.as_deref().unwrap_or(recipe)
        } else {
            recipe
        }
    }

    pub(crate) fn admit(
        &mut self,
        object: ObjectRef,
        leaf: &ForeignLeaf,
        target: &str,
        path: Option<&str>,
        budget: &Debit<'_>,
        bytes: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<(), AdmissionError> {
        let row = match self.0.entry(object.hash) {
            std::collections::btree_map::Entry::Occupied(at) => at.into_mut(),
            std::collections::btree_map::Entry::Vacant(at) => at.insert(StagedArchive {
                archive: SealedArchive::open(bytes()?, object, &leaf.module, target, path, budget)?,
                late_load: late_load::ArchiveAudit::admitted(target, object.hash),
                object,
                rows: BTreeMap::new(),
            }),
        };
        row.archive.check_headers(object, leaf, target, path)?;
        if !row.rows.contains_key(&leaf.module) {
            let system = leaf
                .targets()
                .iter()
                .find(|row| row.target == target)
                .map_or(&[][..], |row| row.system.as_slice());
            budget.charge_bytes(size_of::<(DefPath, ArchiveRow)>().saturating_mul(2))?;
            budget.charge_bytes(path.map_or(0, str::len))?;
            budget.allocation::<String>(system.len())?;
            for name in system {
                budget.charge_bytes(name.len())?;
            }
            row.rows.insert(
                leaf.module.clone(),
                ArchiveRow {
                    path: path.map(str::to_owned),
                    system: system.to_vec(),
                },
            );
        }
        Ok(())
    }

    pub(crate) fn system_libraries(&self) -> BTreeSet<&str> {
        self.0
            .values()
            .flat_map(|archive| archive.rows.values())
            .flat_map(|row| row.system.iter().map(String::as_str))
            .collect()
    }

    pub(crate) fn closure_audits(&self) -> impl Iterator<Item = &late_load::ArchiveAudit> {
        self.0.values().map(|row| &row.late_load)
    }

    pub(crate) fn has_archives(&self) -> bool {
        !self.0.is_empty()
    }

    pub(crate) fn pins(&self) -> impl Iterator<Item = ContentHash> + '_ {
        self.0.keys().chain(self.1.keys()).copied()
    }

    pub(crate) fn contain(&mut self, pin: ContentHash, artifact: Vec<u8>) {
        self.1.insert(pin, artifact);
    }

    /// The precompiled artifact of the contained module pinned `pin`.
    pub(crate) fn artifact(&self, pin: ContentHash) -> Option<&[u8]> {
        self.1.get(&pin).map(Vec::as_slice)
    }

    pub(crate) fn contains(&self, pin: ContentHash) -> bool {
        self.0.contains_key(&pin) || self.1.contains_key(&pin)
    }

    pub(crate) fn definitions(
        &self,
        budget: &Debit<'_>,
    ) -> Result<ForeignDefinitions<'_>, AdmissionError> {
        let mut sorted = Vec::new();
        for staged in self.0.values() {
            budget.reserve(&mut sorted, staged.rows.len())?;
            sorted.extend(staged.rows.iter().map(|(module, row)| {
                (
                    &staged.archive,
                    ArchiveOrigin {
                        module,
                        object: staged.object,
                        path: row.path.as_deref(),
                    },
                    row.system.as_slice(),
                )
            }));
        }
        sorted.sort_unstable_by(|a, b| a.1.module.cmp(b.1.module));
        check_distinct_definitions(sorted, budget)
    }

    pub(crate) fn read_archives(&self) -> std::io::Result<Vec<(String, Vec<u8>)>> {
        use std::os::unix::fs::FileExt;
        self.0
            .values()
            .map(|row| {
                let file = row.archive.file.file();
                let mut bytes = vec![0; file.metadata()?.len() as usize];
                file.read_exact_at(&mut bytes, 0)?;
                let path = row.rows.values().next().and_then(|row| row.path.as_deref());
                Ok((archive_name(row.object, path), bytes))
            })
            .collect()
    }

    /// Check the actual generated inputs, the files `inputs` and the object
    /// bytes `members` the link bundles, then give LLD only the sealed
    /// descriptors. The owner lives across LLD's invocation.
    pub(crate) fn append_link_inputs(
        &self,
        inputs: &mut Vec<PathBuf>,
        members: &[std::sync::Arc<[u8]>],
        runtime: &Path,
        recipe: &crate::tool_inputs::LinkRecipe,
    ) -> Result<(), AdmissionError> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut symbols = self.definitions(&self.listed_budget().debit())?;
        symbols.check_tool_inputs(runtime, recipe)?;
        for input in inputs.iter() {
            symbols.check_link_input(&std::fs::read(input)?, "the generated code")?;
        }
        for member in members {
            symbols.check_link_input(member, "the generated code")?;
        }
        symbols.check_imports(recipe)?;
        for row in self.0.values() {
            inputs.push(row.archive.file.path()?);
        }
        Ok(())
    }
}

struct IndexedSymbol {
    offset: Option<u64>,
    /// The first definition matches the indexed member and is a global function.
    /// A second definition makes the symbol ambiguous.
    definition_matches: Option<bool>,
}

struct Member {
    name: String,
    symbols: Vec<Symbol>,
    /// The global and weak symbols the member leaves undefined, in symbol order.
    imports: Vec<Import>,
    abi: Vec<Option<Vec<u8>>>,
    bad_feature: Option<String>,
}

struct Symbol {
    name: Vec<u8>,
    strong_function: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ArchiveOrigin<'a> {
    pub object: ObjectRef,
    pub module: &'a DefPath,
    pub path: Option<&'a str>,
}

impl ArchiveOrigin<'_> {
    fn label(self) -> String {
        format!(
            "archive {} of {}",
            archive_name(self.object, self.path),
            self.module
        )
    }
}

/// What the admitted archives define, and what they import that no archive
/// defines. Symbol names are the object file's own: on Mach-O they carry the
/// platform's leading `_`, which diagnostics leave out.
pub(crate) struct ForeignDefinitions<'a> {
    defined: BTreeMap<&'a [u8], ArchiveOrigin<'a>>,
    /// Archive selections in module order, including separate rows for shared pins.
    rows: Vec<SelectedArchive<'a>>,
    /// The imports no input read so far defines.
    unresolved: BTreeSet<&'a [u8]>,
    macho: bool,
}

type SelectedArchive<'a> = (&'a SealedArchive, ArchiveOrigin<'a>, &'a [String]);

/// `symbol` as C names it: Mach-O symbols carry a leading `_`.
fn c_name(symbol: &[u8], macho: bool) -> std::borrow::Cow<'_, str> {
    let symbol = if macho {
        symbol.strip_prefix(b"_").unwrap_or(symbol)
    } else {
        symbol
    };
    String::from_utf8_lossy(symbol)
}

pub(crate) fn check_distinct_definitions<'a>(
    archives: Vec<SelectedArchive<'a>>,
    budget: &Debit<'_>,
) -> Result<ForeignDefinitions<'a>, AdmissionError> {
    let mut seen = BTreeSet::new();
    let mut definitions = BTreeMap::<&[u8], ArchiveOrigin<'_>>::new();
    let scratch = budget.scratch();
    let mut provided = BTreeSet::new();
    for &(archive, origin, _) in &archives {
        budget.check()?;
        if !seen.insert(origin.object.hash) {
            continue;
        }
        for member in &archive.members {
            for symbol in &member.symbols {
                budget.charge_slots(1)?;
                let (name, version) = imports::elf_version(&symbol.name, archive.macho);
                let (version, default) =
                    match version.and_then(|version| version.strip_prefix(b"@")) {
                        Some(version) => (Some(version), true),
                        None => (version, false),
                    };
                scratch.charge_bytes(size_of::<(&[u8], Option<&[u8]>)>().saturating_mul(2))?;
                provided.insert((name, version));
                if default {
                    scratch.charge_bytes(size_of::<(&[u8], Option<&[u8]>)>().saturating_mul(2))?;
                    provided.insert((name, None));
                }
                match definitions.entry(name) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        budget.charge_bytes(size_of::<(&[u8], ArchiveOrigin<'_>)>())?;
                        entry.insert(origin);
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        let previous = *entry.get();
                        if previous.object.hash != origin.object.hash {
                            return Err(collision(name, previous, &origin.label(), archive.macho));
                        }
                    }
                }
            }
        }
    }
    let mut unresolved = BTreeSet::new();
    seen.clear();
    for &(archive, origin, _) in &archives {
        if !seen.insert(origin.object.hash) {
            continue;
        }
        for member in &archive.members {
            for symbol in &member.imports {
                let name = symbol.name.as_slice();
                if provided.contains(&imports::elf_version(name, archive.macho)) {
                    continue;
                }
                budget.charge_slots(1)?;
                if unresolved.insert(name) {
                    budget.charge_bytes(size_of::<&[u8]>().saturating_mul(2))?;
                }
            }
        }
    }
    let macho = archives
        .first()
        .is_some_and(|(archive, _, _)| archive.macho);
    Ok(ForeignDefinitions {
        defined: definitions,
        rows: archives,
        unresolved,
        macho,
    })
}

fn collision(
    symbol: &[u8],
    archive: ArchiveOrigin<'_>,
    other: &str,
    macho: bool,
) -> AdmissionError {
    AdmissionError::Refused(format!(
        "FFI-3: symbol {} is defined by {} and by {other}",
        c_name(symbol, macho),
        archive.label()
    ))
}

/// The binary inputs of the toolchain's recipe.
pub(crate) fn recipe_binaries(
    recipe: &crate::tool_inputs::LinkRecipe,
    macho: bool,
) -> std::io::Result<Vec<PathBuf>> {
    Ok(if macho {
        recipe.binaries.clone()
    } else {
        hirsel_native_link::link_closure::closure(
            &recipe.args,
            crate::tool_inputs::INPUT_MARKER,
            true,
        )?
        .binaries
    })
}

fn refuse(context: &str, problem: impl std::fmt::Display) -> AdmissionError {
    AdmissionError::Refused(format!("FFI-3: {context}{problem}"))
}

fn archive_name(archive: ObjectRef, path: Option<&str>) -> String {
    path.map_or_else(|| format!("object {}", archive.hash), str::to_owned)
}

fn context(archive: ObjectRef, module: &DefPath, target: &str, path: Option<&str>) -> String {
    let file = archive_name(archive, path);
    format!("archive {file} of {} for {target}", module,)
}

impl SealedArchive {
    pub(crate) fn open(
        mut bytes: Vec<u8>,
        archive: ObjectRef,
        module: &DefPath,
        target: &str,
        path: Option<&str>,
        budget: &Debit<'_>,
    ) -> Result<Self, AdmissionError> {
        let seal_error =
            || AdmissionError::Refused("FFI-3: this host cannot seal staged archives".into());
        let mut sealed = seal(&bytes).map_err(|_| seal_error())?;
        let context = context(archive, module, target, path);
        let file = sealed.file_mut();
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(0))?;
        let observed = if length == bytes.len() as u64 {
            file.read_exact(&mut bytes)?;
            ObjectKind::ForeignArchive.hash(&bytes)
        } else {
            ObjectKind::ForeignArchive
                .hash_stream(length, |hash| std::io::copy(file, hash).map(|_| ()))?
        };
        if observed != archive.hash {
            return Err(refuse(
                &context,
                format!(
                    " does not match its pin: expected sha256 {}, found sha256 {}",
                    archive.hash, observed,
                ),
            ));
        }
        if length != archive.len || length != bytes.len() as u64 {
            return Err(AdmissionError::Binding(
                "inconsistent length for a sealed foreign archive",
            ));
        }
        if bytes.starts_with(THIN) {
            return Err(refuse(
                &context,
                " is a thin archive; its members are not inside the pinned bytes",
            ));
        }
        let bad_ar = || refuse(&context, " is not an indexed ar archive");
        if !bytes.starts_with(AR) {
            return Err(bad_ar());
        }
        let ar = ArchiveFile::parse(bytes.as_slice()).map_err(|_| bad_ar())?;
        if !matches!(
            ar.kind(),
            ArchiveKind::Gnu | ArchiveKind::Gnu64 | ArchiveKind::Bsd | ArchiveKind::Bsd64
        ) {
            return Err(bad_ar());
        }
        let indexed = ar.symbols().map_err(|_| bad_ar())?.ok_or_else(bad_ar)?;
        // The member list lives while the members parse; the index and the
        // parsed members are held by the sealed archive.
        let listing = budget.scratch();
        let mut objects = Vec::new();
        for member in ar.members() {
            let member = member.map_err(|_| bad_ar())?;
            let name = member.name();
            if name.is_empty()
                || matches!(name, b"." | b"..")
                || name.iter().any(|b| matches!(b, b'/' | b'\\' | 0))
            {
                return Err(bad_ar());
            }
            let head = member.header().ok_or_else(bad_ar)?;
            let offset = std::ptr::from_ref(head)
                .addr()
                .checked_sub(bytes.as_ptr().addr())
                .ok_or_else(bad_ar)?;
            let data = member.data(bytes.as_slice()).map_err(|_| bad_ar())?;
            listing.reserve(&mut objects, 1)?;
            listing.charge_bytes(name.len())?;
            objects.push((
                offset as u64,
                String::from_utf8_lossy(name).into_owned(),
                data,
            ));
        }
        // An index names actual member headers, never a location inside an object.
        let mut symbols = BTreeMap::<Vec<u8>, IndexedSymbol>::new();
        for entry in indexed {
            let entry = entry.map_err(|_| bad_ar())?;
            let offset = entry.offset().0;
            if objects
                .binary_search_by_key(&offset, |&(offset, _, _)| offset)
                .is_err()
            {
                return Err(bad_ar());
            }
            if let Some(symbol) = symbols.get_mut(entry.name()) {
                symbol.offset = None;
            } else {
                // A B-tree node is at least half full, so an entry holds at
                // most two slots besides its name.
                budget.charge_bytes(
                    size_of::<(Vec<u8>, IndexedSymbol)>()
                        .saturating_mul(2)
                        .saturating_add(entry.name().len()),
                )?;
                symbols.insert(
                    entry.name().to_vec(),
                    IndexedSymbol {
                        offset: Some(offset),
                        definition_matches: None,
                    },
                );
            }
        }
        budget.allocation::<Member>(objects.len())?;
        let mut members = Vec::with_capacity(objects.len());
        for (offset, name, bytes) in objects {
            let bad_member = || {
                refuse(
                    &context,
                    format!(": member {name} is not a relocatable object for {target}"),
                )
            };
            let member = match hirsel_core_layout::Target::from_triple(target) {
                Some(target) => match target.apple() {
                    Some(apple) => macho::parse_member(bytes, &name, apple, budget)?,
                    None => elf::parse_member(bytes, &name, target, budget)?,
                },
                None => None,
            }
            .ok_or_else(bad_member)?;
            for symbol in &member.symbols {
                if let Some(indexed) = symbols.get_mut(&symbol.name) {
                    indexed.definition_matches = Some(
                        indexed.definition_matches.is_none()
                            && indexed.offset == Some(offset)
                            && symbol.strong_function,
                    );
                }
            }
            members.push(member);
        }
        Ok(Self {
            file: sealed,
            macho: is_macho(target),
            indexed: symbols,
            members,
        })
    }

    pub(crate) fn check_headers(
        &self,
        archive: ObjectRef,
        leaf: &ForeignLeaf,
        target: &str,
        path: Option<&str>,
    ) -> Result<(), AdmissionError> {
        let context = context(archive, &leaf.module, target, path);
        // Mach-O names a C symbol with a leading `_`.
        let mangle = if self.macho { "_" } else { "" };
        for function in &leaf.functions {
            let symbol = format!("{}{}", leaf.symbols, function.identity.definition.0.name);
            let defines = self
                .indexed
                .get(format!("{mangle}{symbol}").as_bytes())
                .is_some_and(|row| row.definition_matches == Some(true));
            if !defines {
                let site = function.identity.definition.to_string();
                return Err(refuse(
                    &context,
                    format!(" does not define {symbol}, declared at {site}"),
                ));
            }
        }
        for member in &self.members {
            if let Some(feature) = &member.bad_feature {
                return Err(refuse(
                    &context,
                    format!(
                        ": member {} has {feature}, which is not an admitted object feature",
                        member.name,
                    ),
                ));
            }
        }
        let prefix = format!("{mangle}{}", leaf.symbols);
        for member in &self.members {
            if let Some(symbol) = member
                .symbols
                .iter()
                .find(|s| !s.name.starts_with(prefix.as_bytes()))
            {
                let symbol = c_name(&symbol.name, self.macho);
                return Err(refuse(
                    &context,
                    format!(
                        ": member {} defines {symbol}, which does not start with the prefix {}",
                        member.name, leaf.symbols,
                    ),
                ));
            }
        }
        let mut abi = self.members.iter().flat_map(|m| &m.abi);
        let [Some(Some(abi)), None] = [abi.next(), abi.next()] else {
            return Err(refuse(&context, " has no ABI text"));
        };
        let abi = std::str::from_utf8(abi).unwrap_or("");
        for function in &leaf.functions {
            let symbol = format!("{}{}", leaf.symbols, function.identity.definition.0.name);
            let expected = crate::foreign_header::Abi::parse(&function.header)
                .ok_or(AdmissionError::Binding("invalid foreign function header"))?
                .line(&symbol, leaf.thread());
            let mut lines = abi
                .split_inclusive('\n')
                .filter_map(|line| line.strip_suffix('\n'))
                .filter(|line| {
                    line.strip_prefix(&symbol)
                        .is_some_and(|rest| rest.starts_with(' '))
                });
            let actual = match (lines.next(), lines.next()) {
                (Some(line), None) => line,
                _ => "missing",
            };
            if actual != expected {
                let site = function.identity.definition.to_string();
                return Err(refuse(
                    &context,
                    format!(
                        ": the ABI of {symbol} is {actual}, but its header declares {expected}, declared at {site}"
                    ),
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn seal(bytes: &[u8]) -> std::io::Result<hirsel_host_tools::SealedFile> {
    let mut sealed = hirsel_host_tools::SealedFile::new(c"hirsel-foreign")?;
    sealed.file_mut().write_all(bytes)?;
    sealed.seal()?;
    Ok(sealed)
}

fn is_macho(target: &str) -> bool {
    use hirsel_core_layout::ObjectFormat;
    hirsel_core_layout::Target::from_triple(target).is_some_and(|target| {
        match target.object_format() {
            ObjectFormat::MachO => true,
            ObjectFormat::Elf => false,
        }
    })
}
