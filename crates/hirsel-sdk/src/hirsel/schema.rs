//! Hirsel type and custom ordered-key codec emission from Describe schemas.
use crate::Error;
use crate::contract::nominal_name;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

const HIRSEL_KEYWORDS: &[&str] = &[
    "bound",
    "break",
    "bytes",
    "clone",
    "codec",
    "cold",
    "compact",
    "const",
    "continue",
    "copy",
    "cross",
    "drop",
    "else",
    "false",
    "fn",
    "for",
    "forever",
    "from",
    "if",
    "in",
    "inert",
    "key",
    "let",
    "limit",
    "loop",
    "match",
    "mut",
    "noalloc",
    "noalloc_drop",
    "opaque",
    "ordered",
    "own",
    "packed",
    "pkg",
    "plain",
    "pub",
    "region",
    "removed",
    "resource",
    "return",
    "scoped",
    "send",
    "shareable",
    "simd",
    "steps",
    "streamable",
    "take",
    "test",
    "to",
    "true",
    "type",
    "via",
    "view",
    "waits",
    "was",
    "where",
    "while",
];

pub(super) fn sanitize_lower_ident(raw: &str) -> String {
    let mut out = String::new();
    for (i, ch) in raw.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if i == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch == '-' || ch == '/' || ch == '.' {
            out.push('_');
        } else {
            let _ = write!(out, "_u{:x}_", u32::from(ch));
        }
    }
    if out.is_empty() || out == "_" || HIRSEL_KEYWORDS.contains(&out.as_str()) {
        out.push_str("_v");
    }
    if out.starts_with('_') {
        out.insert(0, 'v');
    }
    out
}

pub(super) fn sanitize_field_ident(raw: &str) -> String {
    let mut out = String::new();
    for (i, ch) in raw.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if i == 0 && ch.is_ascii_digit() {
                out.push('f');
            }
            out.push(ch);
        } else {
            let _ = write!(out, "_u{:x}_", u32::from(ch));
        }
    }
    if out.is_empty()
        || out == "_"
        || out.starts_with(|c: char| c.is_ascii_uppercase())
        || HIRSEL_KEYWORDS.contains(&out.as_str())
    {
        out.insert_str(0, "f_");
    }
    out
}

pub(super) fn sanitize_upper_ident(raw: &str) -> String {
    let mut out = String::new();
    let mut cap = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if cap {
                out.push(ch.to_ascii_uppercase());
                cap = false;
            } else {
                out.push(ch);
            }
        } else if ch == '_' || ch == '-' || ch == '/' || ch == '.' {
            cap = true;
        } else {
            let _ = write!(out, "U{:X}", u32::from(ch));
            cap = true;
        }
    }
    if !out.starts_with(|c: char| c.is_ascii_uppercase()) {
        out.insert(0, 'T');
    }
    if is_reserved_type_name(&out) {
        out.push_str("Type");
    }
    out
}

fn is_reserved_type_name(name: &str) -> bool {
    matches!(
        name,
        "Api"
            | "Arc"
            | "Args"
            | "Book"
            | "Box"
            | "Bytes"
            | "Capacity"
            | "Clock"
            | "Deque"
            | "Dir"
            | "Exit"
            | "FateAnswer"
            | "Inline"
            | "List"
            | "Live"
            | "Map"
            | "Net"
            | "Never"
            | "Option"
            | "Order"
            | "Process"
            | "Publication"
            | "Random"
            | "Receiver"
            | "Result"
            | "Sender"
            | "Simd"
            | "StaticFn"
            | "Stderr"
            | "Stdin"
            | "Stdout"
            | "String"
            | "Task"
            | "Tasks"
            | "Telemetry"
            | "Until"
            | "View"
            | "WaitError"
    )
}

pub(super) fn sanitize_variant_ident(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            let _ = write!(out, "U{:X}", u32::from(ch));
        }
    }
    if !out.starts_with(|c: char| c.is_ascii_uppercase()) {
        out.insert(0, 'V');
    }
    out
}

pub(super) fn hirsel_string_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn hirsel_bytes_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 3);
    out.push_str("b\"");
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(char::from(b)),
            _ => {
                let _ = write!(out, "\\x{b:02x}");
            }
        }
    }
    out.push('"');
    out
}

/// Emits nominal Hirsel types across all schemas of a Place, deduplicating structurally identical
/// definitions under readable short names and disambiguating distinct collisions.
pub(super) struct TypePool {
    reserved: BTreeSet<String>,
    by_canonical: BTreeMap<String, String>,
    pub(super) defs: String,
    pub(super) aliases: String,
}

impl TypePool {
    pub(super) fn new(reserved: BTreeSet<String>) -> Self {
        Self {
            reserved,
            by_canonical: BTreeMap::new(),
            defs: String::new(),
            aliases: String::new(),
        }
    }

    pub(super) fn emit_schema(
        &mut self,
        schema: &crate::Schema,
        alias_name: &str,
    ) -> Result<String, Error> {
        let definitions = schema.definitions();
        let inline = inline_reachability(definitions);
        let resolved_names = self.register_definitions(definitions, &inline, alias_name)?;
        let root_ty = render_type(schema.root(), &resolved_names, &inline, None)?;
        writeln!(self.aliases, "pub type {alias_name} = {root_ty}")?;
        Ok(root_ty)
    }

    pub(super) fn emit_custom_ordered_key(
        &mut self,
        schema: &crate::Schema,
        type_name: &str,
        stem: &str,
    ) -> Result<String, Error> {
        let definitions = schema.definitions();
        let inline = inline_reachability(definitions);
        let resolved_names = self.register_definitions(definitions, &inline, type_name)?;
        super::ordered_key::emit_custom_ordered_key(
            schema.root(),
            definitions,
            &resolved_names,
            &inline,
            type_name,
            stem,
        )
    }

    fn register_definitions(
        &mut self,
        definitions: &[Value],
        inline: &[Vec<bool>],
        scope: &str,
    ) -> Result<Vec<String>, Error> {
        let mut resolved = vec![String::new(); definitions.len()];
        let mut canonical_keys = Vec::with_capacity(definitions.len());
        for i in 0..definitions.len() {
            let canonical = canonical_definition_key(i, definitions);
            canonical_keys.push(canonical);
        }
        let mut newly_added = Vec::new();
        for (i, def) in definitions.iter().enumerate() {
            if let Some(existing) = self.by_canonical.get(&canonical_keys[i]) {
                resolved[i] = existing.clone();
                continue;
            }
            let raw_name = def["name"].as_str().unwrap_or("Def");
            let short = sanitize_upper_ident(nominal_name(raw_name));
            let chosen = if self.reserved.insert(short.clone()) {
                short
            } else {
                let mut candidate = format!("{scope}Def{i}_{short}");
                let mut n = 0usize;
                while !self.reserved.insert(candidate.clone()) {
                    n += 1;
                    candidate = format!("{scope}Def{i}_{short}_{n}");
                }
                candidate
            };
            self.by_canonical
                .insert(canonical_keys[i].clone(), chosen.clone());
            resolved[i] = chosen;
            newly_added.push(i);
        }
        for i in newly_added {
            self.emit_definition(i, &definitions[i], definitions, &resolved, inline)?;
        }
        Ok(resolved)
    }

    fn emit_definition(
        &mut self,
        index: usize,
        def: &Value,
        definitions: &[Value],
        names: &[String],
        inline: &[Vec<bool>],
    ) -> Result<(), Error> {
        let name = &names[index];
        let mut active = vec![false; definitions.len()];
        let is_key = def_is_key(index, definitions, &mut active);
        let bounds = if is_key {
            "codec + key + shareable + send"
        } else {
            "codec + shareable + send"
        };
        match def["kind"].as_u64() {
            Some(0) => {
                let fields: Vec<(String, String)> = array(&def["body"])?
                    .iter()
                    .filter(|f| f["removed"] != true)
                    .map(|f| {
                        Ok((
                            sanitize_field_ident(text(&f["name"])?),
                            render_type(&f["type"], names, inline, Some(index))?,
                        ))
                    })
                    .collect::<Result<_, Error>>()?;
                if fields.is_empty() {
                    writeln!(self.defs, "pub type {name} = ()\n")?;
                } else {
                    writeln!(self.defs, "pub type {name}: {bounds} {{")?;
                    for (field, ty) in fields {
                        writeln!(self.defs, "    {field}: {ty},")?;
                    }
                    writeln!(self.defs, "}}\n")?;
                }
            }
            Some(1) => {
                let variants = array(&def["body"])?;
                let has_active = variants.iter().any(|v| v["removed"] != true);
                if !has_active {
                    writeln!(self.defs, "pub type {name} = Never\n")?;
                } else {
                    writeln!(self.defs, "pub type {name}: {bounds} =")?;
                    for (idx, variant) in variants.iter().enumerate() {
                        let prefix = if idx == 0 { "    " } else { "    | " };
                        let removed = if variant["removed"] == true {
                            "removed "
                        } else {
                            ""
                        };
                        let case = sanitize_variant_ident(text(&variant["name"])?);
                        let fields: Vec<String> = array(&variant["fields"])?
                            .iter()
                            .map(|f| render_type(f, names, inline, Some(index)))
                            .collect::<Result<_, Error>>()?;
                        if fields.is_empty() {
                            writeln!(self.defs, "{prefix}{removed}{case}")?;
                        } else {
                            writeln!(self.defs, "{prefix}{removed}{case}({})", fields.join(", "))?;
                        }
                    }
                    self.defs.push('\n');
                }
            }
            Some(2) => {
                let ty = render_type(&def["body"], names, inline, Some(index))?;
                writeln!(self.defs, "pub type {name} = {ty}\n")?;
            }
            _ => return Err("invalid codec definition kind".into()),
        }
        Ok(())
    }
}

fn canonical_definition_key(index: usize, definitions: &[Value]) -> String {
    let mut visited = BTreeMap::new();
    let mut out = String::new();
    canonical_def_inner(index, definitions, &mut visited, &mut out);
    out
}

fn canonical_def_inner(
    index: usize,
    definitions: &[Value],
    visited: &mut BTreeMap<usize, usize>,
    out: &mut String,
) {
    if let Some(&id) = visited.get(&index) {
        let _ = write!(out, "@{id}");
        return;
    }
    let id = visited.len();
    visited.insert(index, id);
    let def = &definitions[index];
    let _ = write!(
        out,
        "D({:?},{:?},",
        def["name"].as_str().unwrap_or(""),
        def["kind"].as_u64()
    );
    match def["kind"].as_u64() {
        Some(0) => {
            out.push('[');
            for f in def["body"].as_array().into_iter().flatten() {
                if f["removed"] == true {
                    continue;
                }
                let _ = write!(out, "{:?}:", f["name"].as_str().unwrap_or(""));
                canonical_expr_inner(&f["type"], definitions, visited, out);
                out.push(',');
            }
            out.push(']');
        }
        Some(1) => {
            out.push('[');
            for v in def["body"].as_array().into_iter().flatten() {
                let _ = write!(
                    out,
                    "{}:{:?}(",
                    v["removed"] == true,
                    v["name"].as_str().unwrap_or("")
                );
                for f in v["fields"].as_array().into_iter().flatten() {
                    canonical_expr_inner(f, definitions, visited, out);
                    out.push(',');
                }
                out.push_str("),");
            }
            out.push(']');
        }
        _ => canonical_expr_inner(&def["body"], definitions, visited, out),
    }
    out.push(')');
}

fn canonical_expr_inner(
    expr: &Value,
    definitions: &[Value],
    visited: &mut BTreeMap<usize, usize>,
    out: &mut String,
) {
    let op = expr[0].as_u64().unwrap_or(255);
    match op {
        19 => {
            let idx = expr[1].as_u64().unwrap_or(0) as usize;
            canonical_def_inner(idx, definitions, visited, out);
        }
        14 | 16 | 21 => {
            let _ = write!(out, "O{op}(");
            canonical_expr_inner(&expr[1], definitions, visited, out);
            out.push(')');
        }
        15 | 17 => {
            let _ = write!(out, "O{op}(");
            canonical_expr_inner(&expr[1], definitions, visited, out);
            out.push(',');
            canonical_expr_inner(&expr[2], definitions, visited, out);
            out.push(')');
        }
        18 => {
            out.push_str("T(");
            for part in expr[1].as_array().into_iter().flatten() {
                canonical_expr_inner(part, definitions, visited, out);
                out.push(',');
            }
            out.push(')');
        }
        _ => {
            let _ = write!(out, "S{op}");
        }
    }
}

fn def_is_key(index: usize, definitions: &[Value], active: &mut [bool]) -> bool {
    if active[index] {
        return true;
    }
    active[index] = true;
    let def = &definitions[index];
    let ok = match def["kind"].as_u64() {
        Some(0) => def["body"].as_array().is_some_and(|fields| {
            fields
                .iter()
                .filter(|f| f["removed"] != true)
                .all(|f| expr_is_key(&f["type"], definitions, active))
        }),
        Some(1) => def["body"].as_array().is_some_and(|variants| {
            variants.iter().filter(|v| v["removed"] != true).all(|v| {
                v["fields"].as_array().is_some_and(|fields| {
                    fields.iter().all(|f| expr_is_key(f, definitions, active))
                })
            })
        }),
        Some(2) => expr_is_key(&def["body"], definitions, active),
        _ => false,
    };
    active[index] = false;
    ok
}

fn expr_is_key(expr: &Value, definitions: &[Value], active: &mut [bool]) -> bool {
    match expr[0].as_u64() {
        Some(0..=10 | 13 | 20) => true,
        Some(11 | 12 | 15) => false,
        Some(14 | 16 | 21) => expr_is_key(&expr[1], definitions, active),
        Some(17) => {
            expr_is_key(&expr[1], definitions, active) && expr_is_key(&expr[2], definitions, active)
        }
        Some(18) => expr[1]
            .as_array()
            .is_some_and(|parts| parts.iter().all(|p| expr_is_key(p, definitions, active))),
        Some(19) => expr[1]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .is_some_and(|i| i < definitions.len() && def_is_key(i, definitions, active)),
        _ => false,
    }
}

fn inline_reachability(definitions: &[Value]) -> Vec<Vec<bool>> {
    let count = definitions.len();
    let mut inline = vec![vec![false; count]; count];
    for (from, def) in definitions.iter().enumerate() {
        let mut held = Vec::new();
        match def["kind"].as_u64() {
            Some(0) => {
                for field in def["body"].as_array().into_iter().flatten() {
                    if field["removed"] != true {
                        held_inline(&field["type"], &mut held);
                    }
                }
            }
            Some(1) => {
                for variant in def["body"].as_array().into_iter().flatten() {
                    if variant["removed"] != true {
                        for field in variant["fields"].as_array().into_iter().flatten() {
                            held_inline(field, &mut held);
                        }
                    }
                }
            }
            _ => held_inline(&def["body"], &mut held),
        }
        for to in held {
            if to < count {
                inline[from][to] = true;
            }
        }
    }
    for via in 0..count {
        for from in 0..count {
            if inline[from][via] {
                let reached = inline[via].clone();
                for (to, is_reached) in reached.into_iter().enumerate() {
                    if is_reached {
                        inline[from][to] = true;
                    }
                }
            }
        }
    }
    inline
}

fn held_inline(expr: &Value, held: &mut Vec<usize>) {
    match expr[0].as_u64() {
        Some(16 | 21) => held_inline(&expr[1], held),
        Some(17) => {
            held_inline(&expr[1], held);
            held_inline(&expr[2], held);
        }
        Some(18) => {
            for field in expr[1].as_array().into_iter().flatten() {
                held_inline(field, held);
            }
        }
        Some(19) => held.extend(expr[1].as_u64().and_then(|i| usize::try_from(i).ok())),
        _ => {}
    }
}

pub(super) fn render_type(
    expr: &Value,
    names: &[String],
    inline: &[Vec<bool>],
    owner: Option<usize>,
) -> Result<String, Error> {
    let atom = match expr[0].as_u64() {
        Some(0) => "()",
        Some(1) => "bool",
        Some(2) => "char",
        Some(3) => "u8",
        Some(4) => "u16",
        Some(5) => "u32",
        Some(6) => "u64",
        Some(7) => "i8",
        Some(8) => "i16",
        Some(9) => "i32",
        Some(10) => "i64",
        Some(11) => "f32",
        Some(12) => "f64",
        Some(13) => "String",
        Some(14) if expr[1][0].as_u64() == Some(3) => "Bytes",
        Some(14) => {
            return Ok(format!(
                "List[{}]",
                render_type(&expr[1], names, inline, None)?
            ));
        }
        Some(15) => {
            return Ok(format!(
                "Map[{}, {}]",
                render_type(&expr[1], names, inline, None)?,
                render_type(&expr[2], names, inline, None)?
            ));
        }
        Some(16) => {
            return Ok(format!(
                "Option[{}]",
                render_type(&expr[1], names, inline, owner)?
            ));
        }
        Some(17) => {
            return Ok(format!(
                "Result[{}, {}]",
                render_type(&expr[1], names, inline, owner)?,
                render_type(&expr[2], names, inline, owner)?
            ));
        }
        Some(18) => {
            let parts: Vec<String> = array(&expr[1])?
                .iter()
                .map(|p| render_type(p, names, inline, owner))
                .collect::<Result<_, Error>>()?;
            return Ok(match parts.len() {
                0 => "()".into(),
                1 => parts.into_iter().next().unwrap(),
                _ => format!("({})", parts.join(", ")),
            });
        }
        Some(19) => {
            let target = usize::try_from(expr[1].as_u64().ok_or("invalid codec reference")?)?;
            let name = names.get(target).ok_or("invalid codec definition")?;
            let recursive = owner.is_some_and(|o| o == target || inline[target][o]);
            return Ok(if recursive {
                format!("Box[{name}]")
            } else {
                name.clone()
            });
        }
        Some(20) => "Never",
        Some(21) => {
            return Ok(format!(
                "std.codec.Desc[{}]",
                render_type(&expr[1], names, inline, owner)?
            ));
        }
        _ => return Err("invalid codec opcode".into()),
    };
    Ok(atom.into())
}

pub(super) fn array(value: &Value) -> Result<&[Value], Error> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "expected codec array".into())
}

pub(super) fn text(value: &Value) -> Result<&str, Error> {
    value.as_str().ok_or_else(|| "expected codec name".into())
}
