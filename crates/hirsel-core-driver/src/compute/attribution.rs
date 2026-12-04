//! Retained Wasm code and data symbols from the pinned LLD map.
use hirsel_core_ir::Module;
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

pub(super) fn symbols(
    map: &str,
    module: &Module,
    wasm_bytes: usize,
) -> io::Result<Vec<RetainedSymbol>> {
    let bad_map = || io::Error::other("unexpected compute linker map format");
    let mut lines = map.lines();
    let header = "    Addr      Off     Size Out     In      Symbol";
    if lines.next() != Some(header) {
        return Err(bad_map());
    }
    let columns = header.find(" Out ").unwrap();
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
        let definition = if matches!(section, Section::Code) {
            name.strip_prefix("step")
                .or_else(|| name.strip_prefix("enter"))
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| module.functions.get(index))
                .map(|function| {
                    module.instances[function.instance.index()]
                        .definition
                        .to_string()
                })
        } else {
            None
        };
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
