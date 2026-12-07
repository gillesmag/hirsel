//! Typed `result` payloads and the field tables `--help --json` publishes for them.
//!
//! [`payload!`](crate::payload) declares a result struct and its [`Payload::FIELDS`] table from the
//! same field list, so the published contract cannot name a field the type lacks or miss one it
//! has. A command writes its `result` by serializing the typed struct, never by indexing a `Value`.

use serde::Serialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

/// One field of a published `result` payload: its wire name, JSON kind, and whether every payload
/// of the type carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub kind: &'static str,
    pub required: bool,
}

/// A `--json` `result` payload whose field table is generated with its declaration.
pub trait Payload: Serialize {
    const FIELDS: &'static [Field];
}

/// The JSON kind a field's Rust type serializes to; `Option<T>` makes the field optional.
pub trait Kind {
    const KIND: &'static str;
    const REQUIRED: bool = true;
}

macro_rules! kinds {
    ($($kind:literal: $($ty:ty),+;)*) => {
        $($(impl Kind for $ty { const KIND: &'static str = $kind; })+)*
    };
}

kinds! {
    "string": String, PathBuf;
    "boolean": bool;
    "integer": u8, u16, u32, u64, i32, i64;
    "any": Value;
}

impl<T: Kind> Kind for Vec<T> {
    const KIND: &'static str = "array";
}

impl<T: Kind> Kind for Option<T> {
    const KIND: &'static str = T::KIND;
    const REQUIRED: bool = false;
}

/// Declare a `result` payload struct and its [`Payload`] field table from one field list. Field
/// names are the wire names: the struct must not rename fields. `Option` fields are optional and
/// must skip serializing `None`.
#[macro_export]
macro_rules! payload {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($(#[$field_meta:meta])* $field_vis:vis $field:ident: $ty:ty,)+
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$field_meta])* $field_vis $field: $ty,)+
        }

        impl $crate::payload::Payload for $name {
            const FIELDS: &'static [$crate::payload::Field] = &[$($crate::payload::Field {
                name: stringify!($field),
                kind: <$ty as $crate::payload::Kind>::KIND,
                required: <$ty as $crate::payload::Kind>::REQUIRED,
            },)+];
        }
    };
}

/// The published description of `T`: required `fields`, `optional_fields`, and each field's JSON
/// kind under `types`.
pub fn describe<T: Payload>() -> Value {
    let names = |required: bool| -> Vec<&str> {
        T::FIELDS
            .iter()
            .filter(|field| field.required == required)
            .map(|field| field.name)
            .collect()
    };
    let types: Map<String, Value> = T::FIELDS
        .iter()
        .map(|field| (field.name.to_owned(), json!(field.kind)))
        .collect();
    json!({"fields": names(true), "optional_fields": names(false), "types": types})
}

/// Whether every field of `part` is a field of `whole` with the same kind: a partial payload (for
/// example a refusal's evidence) stays inside the published contract. Usable in `const` asserts.
pub const fn covers(whole: &[Field], part: &[Field]) -> bool {
    let mut i = 0;
    while i < part.len() {
        let mut found = false;
        let mut j = 0;
        while j < whole.len() {
            if same(whole[j].name, part[i].name) && same(whole[j].kind, part[i].kind) {
                found = true;
            }
            j += 1;
        }
        if !found {
            return false;
        }
        i += 1;
    }
    true
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
