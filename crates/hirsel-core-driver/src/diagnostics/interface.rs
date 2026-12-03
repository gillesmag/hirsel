use crate::CheckProduct;
use hirsel_core_ids::PackageId;
use hirsel_core_resolve::DefinitionKind;
use hirsel_core_syntax::{Item, NodeKind, TokenKind};
use serde::Serialize;
use std::{collections::BTreeMap, io};
#[derive(Serialize)]
pub struct Interface<'a> {
    pub version: u32,
    pub package: PackageId,
    pub modules: Vec<Module<'a>>,
}

#[derive(Serialize)]
pub struct Module<'a> {
    pub path: Vec<String>,
    pub extends_core: bool,
    pub items: Vec<Declaration<'a>>,
}

#[derive(Serialize)]
pub struct Declaration<'a> {
    pub definition: String,
    pub name: String,
    pub kind: &'static str,
    pub signature: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// The unfiltered `InterfaceV1` projection for `package` (identical to
/// `hirsel inspect --interface --json` without `--module` or `--filter`).
pub fn unfiltered_interface<'a>(
    product: &'a CheckProduct,
    package: PackageId,
) -> io::Result<Interface<'a>> {
    interface(product, package, None, None)
}

fn module_matches(path: &[String], requested: &[&str], package_name: &str) -> bool {
    let matches_prefix = |target: &[&str]| {
        !target.is_empty()
            && path.len() >= target.len()
            && path
                .iter()
                .map(String::as_str)
                .zip(target)
                .all(|(a, b)| a == *b)
    };
    if matches_prefix(requested) {
        return true;
    }
    if requested.len() > 1 && requested[0] == package_name {
        return matches_prefix(&requested[1..]);
    }
    false
}

fn declaration_matches_filter(item: &Declaration<'_>, needle: &str) -> bool {
    item.definition.to_ascii_lowercase().contains(needle)
        || item.name.to_ascii_lowercase().contains(needle)
        || item.signature.to_ascii_lowercase().contains(needle)
        || item
            .doc
            .as_deref()
            .is_some_and(|doc| doc.to_ascii_lowercase().contains(needle))
}

pub fn interface<'a>(
    product: &'a CheckProduct,
    package: PackageId,
    module_filter: Option<&str>,
    text_filter: Option<&str>,
) -> io::Result<Interface<'a>> {
    let requested_module: Option<Vec<&str>> = module_filter.map(|value| {
        value
            .split(['/', '.'])
            .filter(|segment| !segment.is_empty())
            .collect()
    });
    if let Some(segments) = &requested_module
        && segments.is_empty()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inspect --module requires a non-empty module name",
        ));
    }
    let mut modules = BTreeMap::new();
    for file in &product.files {
        let path = product.index.module_path(file.module);
        if path.package != package {
            continue;
        }
        if let Some(requested) = &requested_module
            && !module_matches(&path.modules, requested, &package.name)
        {
            continue;
        }
        let module = modules
            .entry(path.modules.clone())
            .or_insert_with(|| Module {
                extends_core: package.name_is("std")
                    && product
                        .index
                        .module_at(&crate::package("core"), &path.modules)
                        .is_some(),
                path: path.modules,
                items: Vec::new(),
            });
        for (ordinal, item) in file.syntax.items().enumerate() {
            let Some(id) =
                product
                    .index
                    .item_definition(file.module, file.file, ordinal as u32, item)
            else {
                continue;
            };
            let definition = product.index.get(id);
            if !definition.visibility.is_public() {
                continue;
            }
            let kind = match definition.kind {
                DefinitionKind::Function => "function",
                DefinitionKind::Constant => "constant",
                DefinitionKind::Type => "type",
                DefinitionKind::Clone => continue,
            };
            let path = product.index.definition_path(id);
            module.items.push(Declaration {
                definition: path.to_string(),
                name: path.0.name.clone(),
                kind,
                signature: signature(item, definition.kind, definition.opaque),
                doc: doc_comment(item),
            });
        }
    }
    if let Some(requested) = module_filter
        && modules.is_empty()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "unknown module `{requested}` in {}@{}",
                package.name, package.version
            ),
        ));
    }
    let mut modules: Vec<_> = modules.into_values().collect();
    if let Some(filter) = text_filter {
        let needle = filter.to_ascii_lowercase();
        for module in &mut modules {
            module
                .items
                .retain(|item| declaration_matches_filter(item, &needle));
        }
        modules.retain(|module| !module.items.is_empty());
    }
    Ok(Interface {
        version: 1,
        package,
        modules,
    })
}

pub fn doc_comment(item: Item<'_>) -> Option<String> {
    let leading: Vec<_> = item
        .range
        .tokens
        .clone()
        .map(|index| item.tree.tokens[index as usize])
        .take_while(|token| token.span.end <= item.file_offset)
        .collect();
    let mut lines = Vec::new();
    let mut next_start = item.file_offset as usize;
    for token in leading.into_iter().rev() {
        if token.kind != TokenKind::DocLine {
            break;
        }
        let gap = &item.text[token.span.end as usize..next_start];
        if gap.bytes().filter(|&b| b == b'\n').count() > 1 {
            break;
        }
        let raw = &item.text[token.span.start as usize..token.span.end as usize];
        let body = raw.strip_prefix("///").unwrap_or(raw);
        let body = body.strip_prefix(' ').unwrap_or(body);
        lines.push(body);
        next_start = token.span.start as usize;
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

pub fn signature(item: Item<'_>, kind: DefinitionKind, opaque: bool) -> &str {
    let root = item.tree.node(item.root);
    let mut children = item
        .tree
        .children(item.root)
        .iter()
        .map(|&id| item.tree.node(id));
    let span = root.origin.span;
    let (start, end) = if opaque {
        // The name, generics and public bounds describe the nominal type.
        // Fields, variants, aliases and owner codec functions are private.
        let visibility =
            children.find(|n| matches!(n.kind, NodeKind::Public | NodeKind::PackageVisibility));
        let end = children
            .filter(|n| matches!(n.kind, NodeKind::Generics | NodeKind::Bounds))
            .last()
            .map_or_else(
                || item.token_span(root.token.unwrap()).end,
                |n| n.origin.span.end,
            );
        (visibility.map_or(span.start, |n| n.origin.span.start), end)
    } else {
        let end = match kind {
            DefinitionKind::Constant => {
                // The constant's declared type is its interface. The expression
                // can refer to private definitions.
                children
                    .find(|n| {
                        !matches!(
                            n.kind,
                            NodeKind::Attribute | NodeKind::Public | NodeKind::PackageVisibility
                        )
                    })
                    .map_or(span.end, |n| n.origin.span.end)
            }
            _ => children
                .find(|n| matches!(n.kind, NodeKind::Block | NodeKind::Drop))
                .map_or(span.end, |n| n.origin.span.start),
        };
        (span.start, end)
    };
    let start = (item.file_offset + start) as usize;
    let end = (item.file_offset + end) as usize;
    item.text[start..end].trim_end()
}
