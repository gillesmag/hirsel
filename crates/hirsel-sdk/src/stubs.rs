//! Export names for generated bindings and `hirsel call` (sdk.md §4).
use super::{Describe, Error};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt;

pub fn entry_path(identity: &[u8]) -> Result<&str, Error> {
    // PROG-9: version byte followed by UTF-8 D A S. D ends at the first '[' or '('.
    let (version, text) = identity
        .split_first()
        .ok_or("Malformed: entry identity version")?;
    if *version != hirsel_core_ids::CODE_IDENTITY_VERSION {
        return Err("Malformed: entry identity version".into());
    }
    let (path, _) = std::str::from_utf8(text)?
        .split_once(['[', '('])
        .ok_or("Malformed: entry signature")?;
    Ok(path)
}

/// A package-independent export name. Components contain decoded source text.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ExportKey {
    pub module: Vec<String>,
    pub name: String,
}

impl ExportKey {
    pub fn from_identity(identity: &[u8]) -> Result<Self, Error> {
        let (package, path) = entry_path(identity)?
            .split_once('/')
            .ok_or("Malformed: definition identity")?;
        if package.is_empty() {
            return Err("Malformed: definition identity".into());
        }
        let components = path
            .split('/')
            .map(decode_component)
            .collect::<Result<_, _>>()?;
        Self::from_components(components)
    }

    /// Compute ABI v2 supplies already-decoded module components and leaf.
    pub fn from_components(mut path: Vec<String>) -> Result<Self, Error> {
        let name = path.pop().ok_or("Malformed: export key")?;
        if name.is_empty() || path.is_empty() || path.iter().any(String::is_empty) {
            return Err("Malformed: export key".into());
        }
        Ok(Self { module: path, name })
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.module
            .iter()
            .map(String::as_str)
            .chain([self.name.as_str()])
    }
}

impl fmt::Display for ExportKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn component(f: &mut fmt::Formatter<'_>, value: &str) -> fmt::Result {
            for ch in value.chars() {
                match ch {
                    '%' => f.write_str("%25")?,
                    '.' => f.write_str("%2E")?,
                    '/' => f.write_str("%2F")?,
                    _ => fmt::Write::write_char(f, ch)?,
                }
            }
            Ok(())
        }
        for (i, part) in self.module.iter().enumerate() {
            if i != 0 {
                f.write_str(".")?;
            }
            component(f, part)?;
        }
        f.write_str("/")?;
        component(f, &self.name)
    }
}

impl std::str::FromStr for ExportKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let (module, name) = text.split_once('/').ok_or("Malformed: export key")?;
        let parts = module.split('.').chain([name]);
        let key = Self::from_components(parts.map(decode_component).collect::<Result<_, _>>()?)?;
        if key.to_string() != text {
            return Err("Malformed: noncanonical export key".into());
        }
        Ok(key)
    }
}

fn decode_component(component: &str) -> Result<String, Error> {
    let mut out = Vec::new();
    let mut bytes = component.bytes();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hi = bytes.next().ok_or("Malformed: percent escape")?;
            let lo = bytes.next().ok_or("Malformed: percent escape")?;
            if !hi.is_ascii_hexdigit() || !lo.is_ascii_hexdigit() {
                return Err("Malformed: percent escape".into());
            }
            u8::from_str_radix(std::str::from_utf8(&[hi, lo])?, 16)?
        } else {
            b
        });
    }
    Ok(String::from_utf8(out)?)
}

pub fn duplicate_stub_name(first: &[u8], second: &[u8]) -> Error {
    format!(
        "DuplicateStubName({:?}, {:?})",
        String::from_utf8_lossy(first),
        String::from_utf8_lossy(second)
    )
    .into()
}

/// Check logical equality without changing entry order or comparing display text.
pub fn check_export_keys<'a>(
    entries: impl IntoIterator<Item = (&'a ExportKey, &'a [u8])>,
) -> Result<(), Error> {
    let mut seen = BTreeMap::new();
    for (key, identity) in entries {
        if let Some(first) = seen.insert(key, identity) {
            return Err(duplicate_stub_name(first, identity));
        }
    }
    Ok(())
}

impl Describe {
    pub(super) fn export_keys(&self) -> Result<Vec<ExportKey>, Error> {
        let keys = self
            .exported
            .iter()
            .map(|entry| ExportKey::from_identity(&entry.identity))
            .collect::<Result<Vec<_>, _>>()?;
        check_export_keys(
            keys.iter()
                .zip(self.exported.iter().map(|entry| entry.identity.as_slice())),
        )?;
        Ok(keys)
    }
}

/// Injective ASCII identifier spelling. Escape the marker itself as well as
/// names the target cannot use verbatim (keywords, punctuation, etc.).
pub(super) fn export_ident(source: &str, verbatim: bool) -> String {
    if source.is_empty() {
        "h_0".to_owned()
    } else if verbatim && !source.starts_with("h_") {
        source.to_owned()
    } else {
        format!("h_{}", hirsel_core_ids::hex::encode(source.as_bytes()))
    }
}

/// TypeScript projection of a role's separate module and entry dictionaries.
#[derive(Default)]
pub(super) struct StubTypes {
    modules: BTreeMap<String, StubTypes>,
    entries: BTreeMap<String, String>,
}

impl StubTypes {
    pub(super) fn insert(&mut self, key: &ExportKey, ty: String) {
        let mut at = self;
        for component in &key.module {
            at = at.modules.entry(component.clone()).or_default();
        }
        at.entries.insert(key.name.clone(), ty);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.modules.is_empty() && self.entries.is_empty()
    }

    pub(super) fn render(&self) -> String {
        let entries = self
            .entries
            .iter()
            .map(|(name, ty)| format!("{}: {ty}", json!(name)))
            .collect::<Vec<_>>();
        let modules = self
            .modules
            .iter()
            .map(|(name, child)| format!("{}: {}", json!(name), child.render()))
            .collect::<Vec<_>>();
        format!(
            "{{ modules: {{ {} }}; entries: {{ {} }} }}",
            modules.join("; "),
            entries.join("; ")
        )
    }
}
