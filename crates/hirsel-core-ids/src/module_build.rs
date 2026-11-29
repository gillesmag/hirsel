//! PACK-3's private worker reply. Process signals and resource exits travel out of band.
use serde::{Deserialize, Serialize};

pub const WORKER: &str = "__build-module";

#[derive(Debug, Deserialize, Serialize)]
pub enum ModuleBuild {
    Built,
    Rejected,
    Unsupported(String),
    ToolRefusal,
}

/// A PACK-3 selection uses the source instance identity from a checked PROG-9
/// descriptor. Type arguments and dictionary texts are in descriptor order.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSelection {
    pub definition: crate::DefPath,
    pub arguments: Vec<String>,
    pub dictionaries: Vec<String>,
}

/// A packed serving image binds a checked schema descriptor without adding a
/// callable export. The registration remains the module's sole executable root.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceSelection {
    pub registration: ExportSelection,
    pub schema: ExportSelection,
}

impl ExportSelection {
    pub fn plain(definition: crate::DefPath) -> Self {
        Self {
            definition,
            arguments: Vec::new(),
            dictionaries: Vec::new(),
        }
    }

    pub fn from_descriptor(identity: &[u8]) -> Option<Self> {
        let text =
            std::str::from_utf8(identity.strip_prefix(&[crate::CODE_IDENTITY_VERSION])?).ok()?;
        let end = text.find(['[', '('])?;
        let encoded = &text[..end];
        let mut definition = crate::DefPath::from_full(encoded)?;
        fn component(value: &str) -> Option<String> {
            let mut bytes = Vec::new();
            let mut rest = value;
            while let Some((before, after)) = rest.split_once('%') {
                bytes.extend_from_slice(before.as_bytes());
                bytes.extend(crate::hex::decode(after.get(..2)?)?);
                rest = after.get(2..)?;
            }
            bytes.extend_from_slice(rest.as_bytes());
            String::from_utf8(bytes).ok()
        }
        definition.0.package.name = component(&definition.0.package.name)?;
        definition.0.name = component(&definition.0.name)?;
        for module in &mut definition.0.modules {
            *module = component(module)?;
        }
        if definition.definition_identity() != encoded {
            return None;
        }
        let (arguments, rest) = identity_list(&text[end..], '[', ']')?;
        let (dictionaries, header) = identity_list(rest, '{', '}')?;
        header.starts_with('(').then_some(Self {
            definition,
            arguments,
            dictionaries,
        })
    }
}

fn identity_list(text: &str, open: char, close: char) -> Option<(Vec<String>, &str)> {
    let Some(rest) = text.strip_prefix(open) else {
        return Some((Vec::new(), text));
    };
    let mut items = Vec::new();
    let mut ends = Vec::new();
    let mut start = 0;
    for (i, ch) in rest.char_indices() {
        if ends.is_empty() && (ch == ',' || ch == close) {
            if i == start {
                return None;
            }
            items.push(rest[start..i].to_owned());
            start = i + 1;
            if ch == close {
                return Some((items, &rest[start..]));
            }
        } else {
            match ch {
                '[' => ends.push(']'),
                '(' => ends.push(')'),
                ']' | ')' if ends.pop() != Some(ch) => return None,
                _ => {}
            }
        }
    }
    None
}
