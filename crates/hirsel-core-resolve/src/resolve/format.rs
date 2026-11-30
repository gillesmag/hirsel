use super::*;

/// Canonical core definitions the checker may read for a cooked format field.
/// Resolution records these signature dependencies once per containing item.
#[derive(Clone, Copy)]
pub enum FormatFunction {
    CharUtf8Len,
    DecimalEmit,
    DecimalPrepare,
    DecimalSize,
    StringBoolText,
    StringByteLen,
    StringEmitInteger,
    StringIntegerField,
    StringIntegerSize,
    StringPadded,
    StringPadding,
    StringPush,
    StringPushChar,
    StringWithCapacity,
    TextAsString,
}

impl FormatFunction {
    pub const ALL: &[Self] = &[
        Self::CharUtf8Len,
        Self::DecimalEmit,
        Self::DecimalPrepare,
        Self::DecimalSize,
        Self::StringBoolText,
        Self::StringByteLen,
        Self::StringEmitInteger,
        Self::StringIntegerField,
        Self::StringIntegerSize,
        Self::StringPadded,
        Self::StringPadding,
        Self::StringPush,
        Self::StringPushChar,
        Self::StringWithCapacity,
        Self::TextAsString,
    ];

    pub const fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::CharUtf8Len => ("char", "utf8_len"),
            Self::DecimalEmit => ("decimal", "emit"),
            Self::DecimalPrepare => ("decimal", "prepare"),
            Self::DecimalSize => ("decimal", "size"),
            Self::StringBoolText => ("string", "bool_text"),
            Self::StringByteLen => ("string", "byte_len"),
            Self::StringEmitInteger => ("string", "emit_integer"),
            Self::StringIntegerField => ("string", "integer_field"),
            Self::StringIntegerSize => ("string", "integer_size"),
            Self::StringPadded => ("string", "padded"),
            Self::StringPadding => ("string", "padding"),
            Self::StringPush => ("string", "push"),
            Self::StringPushChar => ("string", "push_char"),
            Self::StringWithCapacity => ("string", "with_capacity"),
            Self::TextAsString => ("text", "as_string"),
        }
    }
}
impl Resolver<'_, '_> {
    pub(super) fn read_format_helpers(&mut self) {
        if let Some(core) = self.index.core {
            let index = self.index;
            let root = index.packages[core.0 as usize].root;
            for helper in FormatFunction::ALL {
                let (module, name) = helper.path();
                let Some(module) = index
                    .symbols
                    .find(module)
                    .and_then(|m| index.child(root, m))
                else {
                    continue;
                };
                let Some(name) = index.symbols.find(name) else {
                    continue;
                };
                let found = index.definition(module, name).map(Target::Definition);
                self.record(
                    self.item.root,
                    Namespace::Value,
                    LookupScope::Module(module),
                    name,
                    false,
                    found.map_or(LookupResult::Missing, LookupResult::Found),
                );
            }
        }
    }
}

pub fn is_format_write(path: &hirsel_core_ids::DefPath) -> bool {
    path.package_is("std", "1") && path.0.modules == ["format"] && path.0.name == "write"
}

pub const FORMAT_WRITERS: &[&str] = &[
    "write_aligned",
    "write_char",
    "write_integer",
    "write_decimal",
];

impl Resolver<'_, '_> {
    pub(super) fn read_format_writers(&mut self, n: NodeId, d: &Definition) {
        let index = self.index;
        let module = d.site.module;
        let m = &index.modules[module.0 as usize];
        let p = &index.packages[m.package.0 as usize];
        let symbols = &index.symbols;
        if m.parent != Some(p.root)
            || symbols.text(m.name) != "format"
            || symbols.text(p.name) != "std"
            || symbols.text(p.version) != "1"
        {
            return;
        }
        for &helper in FORMAT_WRITERS {
            let Some(name) = symbols.find(helper) else {
                continue;
            };
            let found = index.definition(module, name).map(Target::Definition);
            self.record(
                n,
                Namespace::Value,
                LookupScope::Module(module),
                name,
                false,
                found.map_or(LookupResult::Missing, LookupResult::Found),
            );
        }
    }
}
