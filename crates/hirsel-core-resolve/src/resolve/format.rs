use super::*;

#[derive(Clone, Copy)]
pub enum FormatFunction {
    BytebufHexChunk,
    BytebufTailAppend,
    BytebufTailByte,
    BytebufTailFits,
    BytebufTailText,
    CharUtf8Len,
    DecimalByte,
    DecimalPrepare,
    DecimalSize,
    StringBoolText,
    StringByteLen,
    StringAppendDecimal,
    StringIntegerByte,
    StringIntegerField,
    StringIntegerTail,
    StringIntegerSize,
    StringAlignedByte,
    StringPadding,
    StringPush,
    CharUtf8Byte,
    StringReserve,
    StringWithCapacity,
    TextAsString,
}

impl FormatFunction {
    pub const ALL: &[Self] = &[
        Self::BytebufHexChunk,
        Self::BytebufTailAppend,
        Self::BytebufTailByte,
        Self::BytebufTailFits,
        Self::BytebufTailText,
        Self::CharUtf8Len,
        Self::DecimalByte,
        Self::DecimalPrepare,
        Self::DecimalSize,
        Self::StringBoolText,
        Self::StringByteLen,
        Self::StringAppendDecimal,
        Self::StringIntegerByte,
        Self::StringIntegerField,
        Self::StringIntegerTail,
        Self::StringIntegerSize,
        Self::StringAlignedByte,
        Self::StringPadding,
        Self::StringPush,
        Self::CharUtf8Byte,
        Self::StringReserve,
        Self::StringWithCapacity,
        Self::TextAsString,
    ];

    pub const fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::BytebufHexChunk => ("bytebuf", "hex_chunk"),
            Self::BytebufTailAppend => ("bytebuf", "append"),
            Self::BytebufTailByte => ("bytebuf", "push"),
            Self::BytebufTailFits => ("bytebuf", "tail_fits"),
            Self::BytebufTailText => ("bytebuf", "put"),
            Self::CharUtf8Len => ("char", "utf8_len"),
            Self::DecimalByte => ("core_decimal", "field_byte"),
            Self::DecimalPrepare => ("core_decimal", "prepare"),
            Self::DecimalSize => ("core_decimal", "size"),
            Self::StringBoolText => ("string", "bool_text"),
            Self::StringByteLen => ("string", "byte_len"),
            Self::StringAppendDecimal => ("string", "append_decimal"),
            Self::StringIntegerByte => ("string", "integer_byte"),
            Self::StringIntegerField => ("string", "integer_field"),
            Self::StringIntegerTail => ("string", "integer_tail"),
            Self::StringIntegerSize => ("string", "integer_size"),
            Self::StringAlignedByte => ("string", "aligned_byte"),
            Self::StringPadding => ("string", "padding"),
            Self::StringPush => ("string", "push"),
            Self::CharUtf8Byte => ("char", "utf8_byte"),
            Self::StringReserve => ("string", "reserve"),
            Self::StringWithCapacity => ("string", "with_capacity"),
            Self::TextAsString => ("text", "as_string"),
        }
    }
}
impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn read_format_helpers(&mut self) {
        if self.scratch.format_helpers.is_none() {
            let mut helpers = Vec::new();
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
                    helpers.push((
                        module,
                        name,
                        found.map_or(LookupResult::Missing, LookupResult::Found),
                    ));
                }
            }
            self.scratch.format_helpers = Some(helpers);
        }
        let len = self.scratch.format_helpers.as_ref().map_or(0, Vec::len);
        for i in 0..len {
            let (module, name, result) = self.scratch.format_helpers.as_ref().unwrap()[i];
            self.record(
                self.item.root,
                Namespace::Value,
                LookupScope::Module(module),
                name,
                false,
                result,
            );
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
    "write_hex",
];

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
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
