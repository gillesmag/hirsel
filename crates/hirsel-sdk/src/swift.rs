//! Separate source-only remote and native embedded Swift packages.
use crate::Error;
use hirsel_core_layout::AppleRecord;
use std::path::PathBuf;

mod codec;
mod entries;
mod package;
pub(super) mod remote;

pub use package::{Package, generate};

pub struct Slice {
    pub apple: &'static AppleRecord,
    pub archive: PathBuf,
    pub manifest: Vec<u8>,
    pub digest: [u8; 32],
    pub anchor: String,
}

fn upper_camel(value: &str) -> String {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| format!("{}{}", part[..1].to_ascii_uppercase(), &part[1..]))
        .collect()
}

fn identifier(value: &str) -> String {
    let mut name = String::new();
    for (index, c) in value.char_indices() {
        if c.is_ascii_alphabetic() || (index != 0 && c.is_ascii_digit()) {
            name.push(c);
        } else if c == '_' && !value.starts_with("__hirsel") && !value[index..].starts_with("_u") {
            name.push('_');
        } else {
            use std::fmt::Write;
            write!(name, "_u{:x}_", u32::from(c)).unwrap();
        }
    }
    if name.is_empty() || name == "_" {
        name.push_str("hirsel");
    }
    format!("`{name}`")
}
