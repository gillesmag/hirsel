use serde::Serialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub kind: &'static str,
    pub required: bool,
}

pub trait Payload: Serialize {
    const FIELDS: &'static [Field];
}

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

/// Field names are wire names (do not rename); `Option` fields must skip serializing `None`.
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
