//! The debug bundle (docs/debug-bundle.md): the CoreIR a code revision hashes,
//! its debug map and its source, in one file of named sections.
//!
//! Nothing here is an input of a code address, and no engine or image reads
//! it: a bundle is written beside an image, never into one.
use crate::source::SourceMap;
use crate::{AddressId, Anchor, BlockId, Body, FuncId, Identity, Module, ValueId};
use hirsel_core_ids::{ContentHash, encoding};
use std::cmp::Reverse;

/// What the debug map of a body is derived from: the body's source statements
/// and its local bindings. Empty for a generated body.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct DebugRows {
    /// The span of each source statement, in source order. A nested block's
    /// statements follow the statement that holds the block.
    pub statements: Vec<Anchor>,
    /// Each parameter and local binding, in declaration order.
    pub bindings: Vec<DebugBinding>,
}

/// One parameter or local binding of a body.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct DebugBinding {
    pub name: String,
    /// The binding's type as source text.
    pub ty: String,
    /// Where the binding's value is, or None when the body holds it in no
    /// single value or address (never lowered, or split by scalar promotion).
    pub location: Option<DebugLocation>,
    /// The name at its declaration.
    pub declared: Anchor,
    /// The source range in which the name is bound.
    pub scope: Anchor,
}

/// Where a body holds a binding: an immutable binding's value, or the address
/// of a `let mut` binding's place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DebugLocation {
    Value(ValueId),
    Address(AddressId),
}

impl DebugRows {
    /// A module's rows, one per body in function order. A module's
    /// serialization leaves them out, so whatever keeps a module keeps these
    /// beside it and no hash of the module reads them.
    pub fn of(module: &Module) -> Vec<&DebugRows> {
        let bodies = module.functions.iter().filter_map(|f| f.body.as_ref());
        bodies.map(|body| &body.debug).collect()
    }
    /// Give a module read back from its serialization the rows kept beside it.
    pub fn put(module: &mut Module, rows: Vec<DebugRows>) -> Option<()> {
        let mut bodies = module.functions.iter_mut().filter_map(|f| f.body.as_mut());
        let mut rows = rows.into_iter();
        for (body, rows) in bodies.by_ref().zip(rows.by_ref()) {
            body.debug = rows;
        }
        (bodies.next().is_none() && rows.next().is_none()).then_some(())
    }
    /// Renumber the bindings' locations. A dropped location leaves its declaration row intact.
    pub fn map_locations(&mut self, mut map: impl FnMut(DebugLocation) -> Option<DebugLocation>) {
        for binding in &mut self.bindings {
            binding.location = binding.location.and_then(&mut map);
        }
    }
    /// Every anchor of these rows.
    pub fn anchors_mut(&mut self) -> impl Iterator<Item = &mut Anchor> {
        self.statements.iter_mut().chain(
            self.bindings
                .iter_mut()
                .flat_map(|binding| [&mut binding.declared, &mut binding.scope]),
        )
    }
}

/// The first eight bytes of a bundle.
pub const MAGIC: &[u8; 8] = b"HIRSELDB";
/// The format word: the header and section table layout.
pub const FORMAT: u32 = 1;

/// A position in a body of the bundle's CoreIR: instruction `InstIndex` of the
/// function's instruction table, or the terminator of a block.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Point {
    Inst(u32),
    Terminator(BlockId),
}

/// A point that starts a source statement: the innermost statement that holds
/// the point's anchor is `statement`, and the anchored point before it in its
/// block has another statement or none.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatementRow {
    pub at: Point,
    pub statement: Anchor,
}

/// A parameter or local binding of one function.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct BindingRow {
    pub name: String,
    /// The binding's type as source text.
    pub ty: String,
    /// The value or address that holds it, in the function's numbering.
    pub location: Option<DebugLocation>,
    /// The name at its declaration.
    pub declared: Anchor,
    /// The source range in which the name is bound.
    pub scope: Anchor,
    /// The instructions at which the name is bound, as half-open `InstIndex`
    /// ranges in increasing order: those whose anchor lies in `scope`, an
    /// instruction without an anchor taking the one before it in its block.
    pub live: Vec<(u32, u32)>,
}

/// The tables of one function with a body.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct FunctionMap {
    /// In block order, and within a block in instruction order.
    pub statements: Vec<StatementRow>,
    /// In declaration order.
    pub bindings: Vec<BindingRow>,
}

impl FunctionMap {
    /// Resolve a source spelling at a stop. Storage availability is checked on the
    /// selected declaration; an unavailable inner binding never exposes its parent.
    pub fn binding_at(&self, name: &str, site: Anchor) -> Option<&BindingRow> {
        self.bindings.iter().rev().find(|row| {
            row.name == name
                && name != "_"
                && row.scope.item == site.item
                && row.scope.start <= site.start
                && site.start < row.scope.end
                && site.end <= row.scope.end
        })
    }
}

/// The debug map of a module, parallel to its functions: None for a function
/// without a body.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct DebugMap {
    pub functions: Vec<Option<FunctionMap>>,
}

impl DebugMap {
    /// The debug map of `module`, indexed by its own `(FuncId, InstIndex)`.
    /// A closure's body is a function of its own, so statements are found
    /// among those of every body of the anchor's item.
    pub fn of(module: &Module) -> Self {
        let mut statements = vec![Vec::new(); module.items.len()];
        for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
            for statement in &body.debug.statements {
                if let Some(rows) = statements.get_mut(statement.item.index()) {
                    rows.push(*statement);
                }
            }
        }
        for rows in &mut statements {
            rows.sort_unstable_by_key(|a: &Anchor| (a.start, Reverse(a.end)));
            rows.dedup();
        }
        let functions = module
            .functions
            .iter()
            .map(|function| Some(function_map(function.body.as_ref()?, &statements)))
            .collect();
        Self { functions }
    }
}

/// The innermost of `statements` (by start, then widest first) that holds `anchor`.
fn innermost(statements: &[Vec<Anchor>], anchor: Anchor) -> Option<Anchor> {
    let rows = statements.get(anchor.item.index())?;
    let upto = rows.partition_point(|s| s.start <= anchor.start);
    rows[..upto]
        .iter()
        .rev()
        .find(|s| anchor.end <= s.end)
        .copied()
}

fn function_map(body: &Body, statements: &[Vec<Anchor>]) -> FunctionMap {
    let mut rows = Vec::new();
    // The anchor in effect at each instruction.
    let mut effective = vec![None; body.insts.len()];
    for (b, block) in body.blocks.iter().enumerate() {
        let mut current = None;
        let mut mark = |at: Point, anchor: Anchor| {
            if let Some(statement) = innermost(statements, anchor)
                && current != Some(statement)
            {
                rows.push(StatementRow { at, statement });
                current = Some(statement);
            }
        };
        let mut last = None;
        let start = block.insts.start as usize;
        for i in start..start + block.insts.len as usize {
            if let Some(anchor) = body.inst_anchors.get(i).copied().flatten() {
                last = Some(anchor);
                mark(Point::Inst(i as u32), anchor);
            }
            if let Some(slot) = effective.get_mut(i) {
                *slot = last;
            }
        }
        if let Some(anchor) = block.anchor {
            mark(Point::Terminator(BlockId(b as u32)), anchor);
        }
    }
    let bindings = body
        .debug
        .bindings
        .iter()
        .map(|binding| {
            let scope = binding.scope;
            let mut live: Vec<(u32, u32)> = Vec::new();
            for (i, anchor) in effective.iter().enumerate() {
                let bound = anchor.is_some_and(|a| {
                    a.item == scope.item && scope.start <= a.start && a.end <= scope.end
                });
                if !bound {
                    continue;
                }
                match live.last_mut() {
                    Some(run) if run.1 == i as u32 => run.1 += 1,
                    _ => live.push((i as u32, i as u32 + 1)),
                }
            }
            BindingRow {
                name: binding.name.clone(),
                ty: binding.ty.clone(),
                location: binding.location.filter(|location| match *location {
                    DebugLocation::Value(value) => value.index() < body.values.len(),
                    DebugLocation::Address(address) => address.index() < body.addresses.len(),
                }),
                declared: binding.declared,
                scope,
                live,
            }
        })
        .collect();
    FunctionMap {
        statements: rows,
        bindings,
    }
}

/// A debug bundle: everything a compile of its entry's code revision reads
/// after checking, with the tables and text that name it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DebugBundle {
    /// The compiler that produced the bundle. Its sections are in that
    /// compiler's encoding, so no other compiler reads them.
    pub compiler: ContentHash,
    /// The entry's code revision.
    pub revision: ContentHash,
    /// The target triple the CoreIR and its layouts were produced for.
    pub target: String,
    pub entry: Identity,
    /// Every unit the entry reaches, joined: bodies, signatures, layouts,
    /// static data and items.
    pub module: Module,
    /// The entry's function in `module`.
    pub function: FuncId,
    pub map: DebugMap,
    /// The file of each item of `module` that has source, whole.
    pub sources: SourceMap,
}

/// Why bytes are not a bundle this compiler reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleError {
    /// Not a bundle, or one cut short.
    Malformed(&'static str),
    /// A bundle of another format word.
    Format(u32),
    /// A bundle another compiler wrote.
    Compiler(ContentHash),
    /// A section this format requires is absent.
    Missing(&'static str),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "not a debug bundle: {what}"),
            Self::Format(format) => write!(
                f,
                "debug bundle format {format}; this compiler reads format {FORMAT}"
            ),
            Self::Compiler(compiler) => {
                write!(f, "debug bundle written by another compiler ({compiler})")
            }
            Self::Missing(name) => write!(f, "debug bundle has no `{name}` section"),
        }
    }
}

impl std::error::Error for BundleError {}

const COMPILER: &str = "compiler";
const REVISION: &str = "revision";
const TARGET: &str = "target";
const ENTRY: &str = "entry";
const COREIR: &str = "coreir";
const DEBUG_MAP: &str = "debug-map";
const SOURCE: &str = "source";
/// The linked image's identity-checked detached DWARF, in a native build bundle.
pub const NATIVE_DWARF: &str = "native-dwarf";

/// The named sections of bundle bytes, in file order, without decoding any.
pub fn sections(bytes: &[u8]) -> Result<Vec<(String, &[u8])>, BundleError> {
    Ok(section_table(&mut &*bytes, bytes.len() as u64)?
        .into_iter()
        .map(|(name, range)| (name, &bytes[range.start as usize..range.end as usize]))
        .collect())
}

/// Read only the table, validating every extent against the whole file. An
/// attach needs no CoreIR, source text or matching compiler to find native DWARF.
pub fn section_table(
    input: &mut impl std::io::Read,
    length: u64,
) -> Result<Vec<(String, std::ops::Range<u64>)>, BundleError> {
    let cut = BundleError::Malformed("the file ends inside its header");
    let mut header = [0u8; 16];
    input.read_exact(&mut header).map_err(|_| cut.clone())?;
    if &header[..8] != MAGIC {
        return Err(BundleError::Malformed(
            "the file does not start with HIRSELDB",
        ));
    }
    let format = u32::from_le_bytes(header[8..12].try_into().unwrap());
    if format != FORMAT {
        return Err(BundleError::Format(format));
    }
    let count = u32::from_le_bytes(header[12..].try_into().unwrap());
    let mut at = 16u64;
    let mut table = Vec::new();
    for _ in 0..count {
        let mut size = [0; 1];
        input.read_exact(&mut size).map_err(|_| cut.clone())?;
        let mut name = vec![0; usize::from(size[0])];
        input.read_exact(&mut name).map_err(|_| cut.clone())?;
        let name = String::from_utf8(name)
            .map_err(|_| BundleError::Malformed("a section name is not UTF-8"))?;
        let mut len = [0; 8];
        input.read_exact(&mut len).map_err(|_| cut.clone())?;
        let len = u64::from_le_bytes(len);
        at += 9 + u64::from(size[0]);
        if table.iter().any(|(other, _)| other == &name) {
            return Err(BundleError::Malformed("a section name is repeated"));
        }
        table.push((name, len));
    }
    let mut out = Vec::with_capacity(table.len());
    for (name, len) in table {
        let end = at
            .checked_add(len)
            .filter(|&end| end <= length)
            .ok_or(BundleError::Malformed("the file ends inside a section"))?;
        out.push((name, at..end));
        at = end;
    }
    if at != length {
        return Err(BundleError::Malformed("bytes follow the last section"));
    }
    Ok(out)
}

impl DebugBundle {
    /// The bundle's bytes, written to `out` section by section: the writer
    /// holds no section and no second copy of the bundle. Each section's
    /// length is counted first, for the table that precedes them.
    pub fn write_to(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        self.write_sections(out, false).map(|_| ())
    }

    /// Stage the checked program before linking frees it. The returned file
    /// offset holds the length of the final native-dwarf section, whose bytes
    /// the linker supplies once it knows the executable's addresses.
    pub fn stage_native(&self, out: &mut impl std::io::Write) -> std::io::Result<u64> {
        self.write_sections(out, true)
    }

    fn write_sections(&self, out: &mut impl std::io::Write, native: bool) -> std::io::Result<u64> {
        let coreir = (&self.module, self.function);
        let raw = [
            (COMPILER, &self.compiler.0[..]),
            (REVISION, &self.revision.0[..]),
            (TARGET, self.target.as_bytes()),
        ];
        let encoded = [
            (ENTRY, encoding::fixed_size(&self.entry)?),
            (COREIR, encoding::fixed_size(&coreir)?),
            (DEBUG_MAP, encoding::fixed_size(&self.map)?),
            (SOURCE, encoding::fixed_size(&self.sources)?),
        ];
        out.write_all(MAGIC)?;
        out.write_all(&FORMAT.to_le_bytes())?;
        out.write_all(&((raw.len() + encoded.len() + usize::from(native)) as u32).to_le_bytes())?;
        let lengths = raw.iter().map(|(name, bytes)| (*name, bytes.len() as u64));
        let mut table = Vec::new();
        for (name, length) in lengths
            .chain(encoded)
            .chain(native.then_some((NATIVE_DWARF, 0)))
        {
            table.push(name.len() as u8);
            table.extend_from_slice(name.as_bytes());
            table.extend_from_slice(&length.to_le_bytes());
        }
        let last_length = 16 + table.len() as u64 - 8;
        out.write_all(&table)?;
        for (_, bytes) in raw {
            out.write_all(bytes)?;
        }
        encoding::write_fixed(out, &self.entry)?;
        encoding::write_fixed(out, &coreir)?;
        encoding::write_fixed(out, &self.map)?;
        encoding::write_fixed(out, &self.sources)?;
        Ok(last_length)
    }

    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.write_to(&mut bytes)?;
        Ok(bytes)
    }

    /// The code revision bundle bytes name, read without their other sections.
    pub fn revision_of(bytes: &[u8]) -> Result<ContentHash, BundleError> {
        hash(&sections(bytes)?, REVISION)
    }

    /// Read a bundle `compiler` wrote. Sections of other names are skipped.
    pub fn decode(bytes: &[u8], compiler: ContentHash) -> Result<Self, BundleError> {
        let sections = sections(bytes)?;
        let written = hash(&sections, COMPILER)?;
        if written != compiler {
            return Err(BundleError::Compiler(written));
        }
        let (module, function) = read(&sections, COREIR)?;
        Ok(Self {
            compiler,
            revision: hash(&sections, REVISION)?,
            target: String::from_utf8(section(&sections, TARGET)?.to_vec())
                .map_err(|_| BundleError::Malformed("the target is not UTF-8"))?,
            entry: read(&sections, ENTRY)?,
            module,
            function,
            map: read(&sections, DEBUG_MAP)?,
            sources: read(&sections, SOURCE)?,
        })
    }
}

fn section<'a>(
    sections: &[(String, &'a [u8])],
    name: &'static str,
) -> Result<&'a [u8], BundleError> {
    sections
        .iter()
        .find(|(other, _)| *other == name)
        .map(|&(_, bytes)| bytes)
        .ok_or(BundleError::Missing(name))
}

fn hash(sections: &[(String, &[u8])], name: &'static str) -> Result<ContentHash, BundleError> {
    section(sections, name)?
        .try_into()
        .map(ContentHash)
        .map_err(|_| BundleError::Malformed("a hash section is not 32 bytes"))
}

fn read<T: serde::de::DeserializeOwned>(
    sections: &[(String, &[u8])],
    name: &'static str,
) -> Result<T, BundleError> {
    encoding::read_fixed(section(sections, name)?)
        .map_err(|_| BundleError::Malformed("a section does not decode"))
}
