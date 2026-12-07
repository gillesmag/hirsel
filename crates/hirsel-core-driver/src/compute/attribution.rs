//! Retained Wasm code and data symbols from the pinned LLD map.
use hirsel_core_ir::{FuncId, Module};
use std::io;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Section {
    Code,
    Data,
}

/// A named range from the linker map. Ranges can overlap for aliased symbols.
#[derive(serde::Serialize)]
pub struct RetainedSymbol {
    section: Section,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    definition: Option<String>,
    address: Option<u32>,
    file_offset: Option<u32>,
    bytes: u32,
}

const HEADER: &str = "    Addr      Off     Size Out     In      Symbol";

/// The module functions by link symbol (V2 P2): a D function is its symbol,
/// and its F step entry, thunk or descriptor adds a `.` suffix.
pub(super) struct Functions(std::collections::BTreeMap<String, FuncId>);

impl Functions {
    pub(super) fn new(module: &Module) -> Self {
        let symbols = hirsel_core_ir::capture::link_symbols(module);
        Self(
            symbols
                .into_iter()
                .enumerate()
                .map(|(i, symbol)| (symbol, FuncId(i as u32)))
                .collect(),
        )
    }

    /// The module function a linked function's name lowers.
    pub(super) fn function(&self, name: &str) -> Option<FuncId> {
        let base = name.split_once('.').map_or(name, |(base, _)| base);
        self.0.get(base).copied()
    }

    /// The Hirsel definition a linked function's name lowers.
    pub(super) fn definition(&self, name: &str, module: &Module) -> Option<String> {
        let function = &module.functions[self.function(name)?.index()];
        Some(
            module.instances[function.instance.index()]
                .definition
                .to_string(),
        )
    }
}

/// The input function each code body came from, in function index order. LLD
/// lists one input row per body, indented eight columns, each reading
/// `<object>:(<function>)`.
pub(super) fn code_functions(map: &str) -> io::Result<Vec<String>> {
    let bad_map = || io::Error::other("unexpected compute linker map format");
    let mut lines = map.lines();
    if lines.next() != Some(HEADER) {
        return Err(bad_map());
    }
    let columns = HEADER.find(" Out ").unwrap();
    let mut code = false;
    let mut names = Vec::new();
    for line in lines {
        let (_, rest) = line.split_at_checked(columns).ok_or_else(bad_map)?;
        let name = rest.trim_start();
        match rest.len() - name.len() {
            1 => code = name == "CODE",
            9 if code => {
                let inner = name.rsplit_once(":(").map_or(name, |(_, n)| n);
                names.push(inner.strip_suffix(')').unwrap_or(inner).to_owned());
            }
            _ => {}
        }
    }
    Ok(names)
}

/// The address of each named DATA symbol LLD lists, indented sixteen columns.
pub(super) fn data_addresses(map: &str) -> io::Result<std::collections::BTreeMap<String, u32>> {
    let bad_map = || io::Error::other("unexpected compute linker map format");
    let mut lines = map.lines();
    if lines.next() != Some(HEADER) {
        return Err(bad_map());
    }
    let columns = HEADER.find(" Out ").unwrap();
    let mut data = false;
    let mut out = std::collections::BTreeMap::new();
    for line in lines {
        let (numbers, rest) = line.split_at_checked(columns).ok_or_else(bad_map)?;
        let name = rest.trim_start();
        match rest.len() - name.len() {
            // A section row has no address; a segment row (`.bss`) does.
            1 if numbers.starts_with("       -") => data = name == "DATA",
            17 if data => {
                let address = numbers
                    .split_ascii_whitespace()
                    .next()
                    .ok_or_else(bad_map)?;
                if let Ok(address) = u32::from_str_radix(address, 16) {
                    out.insert(name.to_owned(), address);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

pub(super) fn symbols(
    map: &str,
    module: &Module,
    functions: &Functions,
    wasm_bytes: usize,
) -> io::Result<Vec<RetainedSymbol>> {
    let bad_map = || io::Error::other("unexpected compute linker map format");
    let mut lines = map.lines();
    if lines.next() != Some(HEADER) {
        return Err(bad_map());
    }
    let columns = HEADER.find(" Out ").unwrap();
    // LLD indents input rows by eight columns and symbol rows by sixteen.
    let mut section = None;
    let mut output = Vec::new();
    for line in lines {
        let (numbers, rest) = line.split_at_checked(columns).ok_or_else(bad_map)?;
        let name = rest.trim_start();
        let indent = rest.len() - name.len();
        if indent == 1 && numbers.starts_with("       -") {
            section = match name {
                "CODE" => Some(Section::Code),
                "DATA" => Some(Section::Data),
                _ => None,
            };
        }
        let Some(section) = section.filter(|_| indent == 17) else {
            continue;
        };
        let mut fields = numbers.split_ascii_whitespace();
        let number = |word: &str| u32::from_str_radix(word, 16).map_err(|_| bad_map());
        let optional = |word: &str| (word != "-").then(|| number(word)).transpose();
        let address = optional(fields.next().ok_or_else(bad_map)?)?;
        let file_offset =
            optional(fields.next().ok_or_else(bad_map)?)?.filter(|&offset| offset != 0);
        let bytes = number(fields.next().ok_or_else(bad_map)?)?;
        if file_offset
            .is_some_and(|offset| u64::from(offset) + u64::from(bytes) > wasm_bytes as u64)
        {
            return Err(bad_map());
        }
        let definition = matches!(section, Section::Code)
            .then(|| functions.definition(name, module))
            .flatten();
        output.push(RetainedSymbol {
            section,
            name: name.into(),
            definition,
            address,
            file_offset,
            bytes,
        });
    }
    Ok(output)
}
