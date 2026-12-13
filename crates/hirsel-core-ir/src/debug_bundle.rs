use crate::source::SourceMap;
use crate::{AddressId, Anchor, BlockId, Body, FuncId, Identity, Module, ValueId};
use hirsel_core_ids::{ContentHash, encoding};
use std::cmp::Reverse;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct DebugRows {
    pub statements: Vec<Anchor>,
    pub bindings: Vec<DebugBinding>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct DebugBinding {
    pub name: String,
    pub ty: String,
    pub location: Option<DebugLocation>,
    pub declared: Anchor,
    pub scope: Anchor,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DebugLocation {
    Value(ValueId),
    Address(AddressId),
}

impl DebugRows {
    pub fn of(module: &Module) -> Vec<&DebugRows> {
        let bodies = module.functions.iter().filter_map(|f| f.body.as_ref());
        bodies.map(|body| &body.debug).collect()
    }
    pub fn put(module: &mut Module, rows: Vec<DebugRows>) -> Option<()> {
        let mut bodies = module.functions.iter_mut().filter_map(|f| f.body.as_mut());
        let mut rows = rows.into_iter();
        for (body, rows) in bodies.by_ref().zip(rows.by_ref()) {
            body.debug = rows;
        }
        (bodies.next().is_none() && rows.next().is_none()).then_some(())
    }
    pub fn map_locations(&mut self, mut map: impl FnMut(DebugLocation) -> Option<DebugLocation>) {
        for binding in &mut self.bindings {
            binding.location = binding.location.and_then(&mut map);
        }
    }
    pub fn anchors_mut(&mut self) -> impl Iterator<Item = &mut Anchor> {
        self.statements.iter_mut().chain(
            self.bindings
                .iter_mut()
                .flat_map(|binding| [&mut binding.declared, &mut binding.scope]),
        )
    }
}

pub const MAGIC: &[u8; 8] = b"HIRSELDB";
pub const FORMAT: u32 = 1;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Point {
    Inst(u32),
    Terminator(BlockId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatementRow {
    pub at: Point,
    pub statement: Anchor,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct BindingRow {
    pub name: String,
    pub ty: String,
    pub location: Option<DebugLocation>,
    pub declared: Anchor,
    pub scope: Anchor,
    pub live: Vec<(u32, u32)>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct FunctionMap {
    pub statements: Vec<StatementRow>,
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

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct DebugMap {
    pub functions: Vec<Option<FunctionMap>>,
}

impl DebugMap {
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DebugBundle {
    pub compiler: ContentHash,
    pub revision: ContentHash,
    pub target: String,
    pub entry: Identity,
    pub module: Module,
    pub function: FuncId,
    pub map: DebugMap,
    pub sources: SourceMap,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleError {
    Malformed(&'static str),
    Format(u32),
    Compiler(ContentHash),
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
pub const NATIVE_DWARF: &str = "native-dwarf";

pub fn sections(bytes: &[u8]) -> Result<Vec<(String, &[u8])>, BundleError> {
    Ok(section_table(&mut &*bytes, bytes.len() as u64)?
        .into_iter()
        .map(|(name, range)| (name, &bytes[range.start as usize..range.end as usize]))
        .collect())
}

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
    pub fn write_to(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        self.write_sections(out, false).map(|_| ())
    }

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

    pub fn revision_of(bytes: &[u8]) -> Result<ContentHash, BundleError> {
        hash(&sections(bytes)?, REVISION)
    }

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
