//! Identifier symbols owned by one compilation package, including its dependencies.
//! Safe and session-local: no global interner, locks, or extended lifetimes.
use rustc_hash::FxHashMap;
use std::sync::Arc;
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct Symbol(pub u32);
pub mod sym {
    use super::Symbol;
    pub const NONE: Symbol = Symbol(0);
    pub const PACKED: Symbol = Symbol(109);
    pub const STREAMABLE: Symbol = Symbol(110);
    pub const CLONE: Symbol = Symbol(111);
    pub const CODEC: Symbol = Symbol(112);
    pub const VIA: Symbol = Symbol(113);
    pub const TO: Symbol = Symbol(114);
    pub const FROM: Symbol = Symbol(115);
    pub const REMOVED: Symbol = Symbol(116);
    pub const STEPS: Symbol = Symbol(117);
    pub const SIMD: Symbol = Symbol(118);
    pub const INERT: Symbol = Symbol(119);
    pub const CROSS: Symbol = Symbol(120);
    pub const PKG: Symbol = Symbol(122);
    pub const COLD: Symbol = Symbol(121);
    pub const NOALLOC: Symbol = Symbol(123);
    pub const NOALLOC_DROP: Symbol = Symbol(124);
    pub const LIMIT: Symbol = Symbol(125);
    pub const FOREVER: Symbol = Symbol(126);
    pub const WAS: Symbol = Symbol(127);
    pub const FN: Symbol = Symbol(1);
    pub const LET: Symbol = Symbol(2);
    pub const MUT: Symbol = Symbol(3);
    pub const MATCH: Symbol = Symbol(4);
    pub const IF: Symbol = Symbol(5);
    pub const ELSE: Symbol = Symbol(6);
    pub const LOOP: Symbol = Symbol(7);
    pub const WHILE: Symbol = Symbol(8);
    pub const FOR: Symbol = Symbol(9);
    pub const IN: Symbol = Symbol(10);
    pub const BREAK: Symbol = Symbol(11);
    pub const CONTINUE: Symbol = Symbol(12);
    pub const RETURN: Symbol = Symbol(13);
    pub const TAKE: Symbol = Symbol(14);
    pub const COPY: Symbol = Symbol(15);
    pub const VIEW: Symbol = Symbol(16);
    pub const TYPE: Symbol = Symbol(17);
    pub const QUESTION_FATARROW: Symbol = Symbol(18);
    pub const RESOURCE: Symbol = Symbol(19);
    pub const SCOPED: Symbol = Symbol(20);
    pub const REGION: Symbol = Symbol(21);
    pub const BOUND: Symbol = Symbol(22);
    pub const PUB: Symbol = Symbol(23);
    pub const OPAQUE: Symbol = Symbol(24);
    pub const CONST: Symbol = Symbol(25);
    pub const WHERE: Symbol = Symbol(26);
    pub const TRUE: Symbol = Symbol(27);
    pub const FALSE: Symbol = Symbol(28);
    pub const BYTES: Symbol = Symbol(29);
    pub const DOTDOTEQ: Symbol = Symbol(30);
    pub const SHLEQ: Symbol = Symbol(31);
    pub const SHREQ: Symbol = Symbol(32);
    pub const DOTDOT: Symbol = Symbol(33);
    pub const ARROW: Symbol = Symbol(34);
    pub const FATARROW: Symbol = Symbol(35);
    pub const ANDAND: Symbol = Symbol(36);
    pub const OROR: Symbol = Symbol(37);
    pub const SHL: Symbol = Symbol(38);
    pub const SHR: Symbol = Symbol(39);
    pub const EQEQ: Symbol = Symbol(40);
    pub const NE: Symbol = Symbol(41);
    pub const LE: Symbol = Symbol(42);
    pub const GE: Symbol = Symbol(43);
    pub const PLUSEQ: Symbol = Symbol(44);
    pub const MINUSEQ: Symbol = Symbol(45);
    pub const STAREQ: Symbol = Symbol(46);
    pub const SLASHEQ: Symbol = Symbol(47);
    pub const PERCENTEQ: Symbol = Symbol(48);
    pub const AMPEQ: Symbol = Symbol(49);
    pub const PIPEEQ: Symbol = Symbol(50);
    pub const CARETEQ: Symbol = Symbol(51);
    pub const LPAREN: Symbol = Symbol(52);
    pub const RPAREN: Symbol = Symbol(53);
    pub const LBRACKET: Symbol = Symbol(54);
    pub const RBRACKET: Symbol = Symbol(55);
    pub const LBRACE: Symbol = Symbol(56);
    pub const RBRACE: Symbol = Symbol(57);
    pub const COMMA: Symbol = Symbol(58);
    pub const DOUBLE_COLON: Symbol = Symbol(80);
    pub const COLON: Symbol = Symbol(59);
    pub const SEMICOLON: Symbol = Symbol(60);
    pub const DOT: Symbol = Symbol(61);
    pub const AT: Symbol = Symbol(62);
    pub const QUESTION: Symbol = Symbol(63);
    pub const PLUS: Symbol = Symbol(64);
    pub const MINUS: Symbol = Symbol(65);
    pub const STAR: Symbol = Symbol(66);
    pub const SLASH: Symbol = Symbol(67);
    pub const PERCENT: Symbol = Symbol(68);
    pub const BANG: Symbol = Symbol(69);
    pub const TILDE: Symbol = Symbol(70);
    pub const AMP: Symbol = Symbol(71);
    pub const PIPE: Symbol = Symbol(72);
    pub const CARET: Symbol = Symbol(73);
    pub const EQ: Symbol = Symbol(74);
    pub const LT: Symbol = Symbol(75);
    pub const GT: Symbol = Symbol(76);
    pub const UNDERSCORE: Symbol = Symbol(77);
    pub const DROP: Symbol = Symbol(78);
    pub const COMPACT: Symbol = Symbol(79);
    pub const TEST: Symbol = Symbol(81);
    pub const GRANT: Symbol = Symbol(82);
    pub const OWN: Symbol = Symbol(83);
    pub const SEND: Symbol = Symbol(84);
    pub const WAITS: Symbol = Symbol(85);
    pub const PLAIN: Symbol = Symbol(86);
    pub const SHAREABLE: Symbol = Symbol(87);
    pub const KEY: Symbol = Symbol(88);
    pub const ORDERED: Symbol = Symbol(89);
    pub const INTEGER: Symbol = Symbol(90);
    pub const FLOAT: Symbol = Symbol(91);
    pub const INLINE: Symbol = Symbol(92);
    pub const BOOL: Symbol = Symbol(93);
    pub const CHAR: Symbol = Symbol(94);
    pub const U8: Symbol = Symbol(95);
    pub const U16: Symbol = Symbol(96);
    pub const U32: Symbol = Symbol(97);
    pub const U64: Symbol = Symbol(98);
    pub const I8: Symbol = Symbol(99);
    pub const I16: Symbol = Symbol(100);
    pub const I32: Symbol = Symbol(101);
    pub const I64: Symbol = Symbol(102);
    pub const F32: Symbol = Symbol(103);
    pub const F64: Symbol = Symbol(104);
    pub const NONE_VARIANT: Symbol = Symbol(105);
    pub const SOME_VARIANT: Symbol = Symbol(106);
    pub const OK_VARIANT: Symbol = Symbol(107);
    pub const ERROR_VARIANT: Symbol = Symbol(108);
}
#[inline(always)]
fn pack_short(bytes: &[u8]) -> Option<u64> {
    let len = bytes.len();
    if !(2..=8).contains(&len) {
        return None;
    }
    let mut buf = [0u8; 8];
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b == 0 {
            return None;
        }
        buf[i] = b;
        i += 1;
    }
    Some(u64::from_le_bytes(buf))
}

#[inline(always)]
fn pack_short16(bytes: &[u8]) -> Option<u128> {
    let len = bytes.len();
    if !(9..=16).contains(&len) {
        return None;
    }
    let mut buf = [0u8; 16];
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b == 0 {
            return None;
        }
        buf[i] = b;
        i += 1;
    }
    Some(u128::from_le_bytes(buf))
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Symbols {
    strings: hirsel_core_ids::published::Table<Arc<str>>,
    #[serde(skip)]
    index: FxHashMap<Arc<str>, Symbol>,
    #[serde(skip)]
    short: FxHashMap<u64, Symbol>,
    #[serde(skip)]
    short16: FxHashMap<u128, Symbol>,
    #[serde(skip)]
    single: [Symbol; 128],
    #[serde(skip)]
    has_pkg_qualifier: bool,
}
fn empty_single() -> [Symbol; 128] {
    [sym::NONE; 128]
}
impl<'de> serde::Deserialize<'de> for Symbols {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Wire {
            strings: hirsel_core_ids::published::Table<Arc<str>>,
        }
        let wire = Wire::deserialize(decoder)?;
        let base = wire.strings.base_len();
        let known = Self::default();
        let mut index = known.index;
        let mut short = known.short;
        let mut short16 = known.short16;
        let mut has_pkg_qualifier = false;
        for (i, s) in wire.strings.own_iter().enumerate() {
            if s.is_empty() {
                continue;
            }
            if s.starts_with("pkg$") {
                has_pkg_qualifier = true;
            }
            let id = Symbol((base + i) as u32);
            if let Some(k) = pack_short(s.as_bytes()) {
                short.insert(k, id);
            } else if let Some(k) = pack_short16(s.as_bytes()) {
                short16.insert(k, id);
            }
            index.insert(s.clone(), id);
        }
        Ok(Self {
            strings: wire.strings,
            index,
            short,
            short16,
            single: known.single,
            has_pkg_qualifier,
        })
    }
}
impl Default for Symbols {
    fn default() -> Self {
        let mut strings: Vec<Arc<str>> = vec![
            Arc::from(""),
            Arc::from("fn"),
            Arc::from("let"),
            Arc::from("mut"),
            Arc::from("match"),
            Arc::from("if"),
            Arc::from("else"),
            Arc::from("loop"),
            Arc::from("while"),
            Arc::from("for"),
            Arc::from("in"),
            Arc::from("break"),
            Arc::from("continue"),
            Arc::from("return"),
            Arc::from("take"),
            Arc::from("copy"),
            Arc::from("view"),
            Arc::from("type"),
            Arc::from("?=>"),
            Arc::from("resource"),
            Arc::from("scoped"),
            Arc::from("region"),
            Arc::from("bound"),
            Arc::from("pub"),
            Arc::from("opaque"),
            Arc::from("const"),
            Arc::from("where"),
            Arc::from("true"),
            Arc::from("false"),
            Arc::from("bytes"),
            Arc::from("..="),
            Arc::from("<<="),
            Arc::from(">>="),
            Arc::from(".."),
            Arc::from("->"),
            Arc::from("=>"),
            Arc::from("&&"),
            Arc::from("||"),
            Arc::from("<<"),
            Arc::from(">>"),
            Arc::from("=="),
            Arc::from("!="),
            Arc::from("<="),
            Arc::from(">="),
            Arc::from("+="),
            Arc::from("-="),
            Arc::from("*="),
            Arc::from("/="),
            Arc::from("%="),
            Arc::from("&="),
            Arc::from("|="),
            Arc::from("^="),
            Arc::from("("),
            Arc::from(")"),
            Arc::from("["),
            Arc::from("]"),
            Arc::from("{"),
            Arc::from("}"),
            Arc::from(","),
            Arc::from(":"),
            Arc::from(";"),
            Arc::from("."),
            Arc::from("@"),
            Arc::from("?"),
            Arc::from("+"),
            Arc::from("-"),
            Arc::from("*"),
            Arc::from("/"),
            Arc::from("%"),
            Arc::from("!"),
            Arc::from("~"),
            Arc::from("&"),
            Arc::from("|"),
            Arc::from("^"),
            Arc::from("="),
            Arc::from("<"),
            Arc::from(">"),
            Arc::from("_"),
            Arc::from("drop"),
            Arc::from("compact"),
            Arc::from("::"),
            Arc::from("test"),
            Arc::from("grant"),
            Arc::from("own"),
            Arc::from("send"),
            Arc::from("waits"),
            Arc::from("plain"),
            Arc::from("shareable"),
            Arc::from("key"),
            Arc::from("ordered"),
            Arc::from("integer"),
            Arc::from("float"),
            Arc::from("Inline"),
            Arc::from("bool"),
            Arc::from("char"),
            Arc::from("u8"),
            Arc::from("u16"),
            Arc::from("u32"),
            Arc::from("u64"),
            Arc::from("i8"),
            Arc::from("i16"),
            Arc::from("i32"),
            Arc::from("i64"),
            Arc::from("f32"),
            Arc::from("f64"),
            Arc::from("None"),
            Arc::from("Some"),
            Arc::from("Ok"),
            Arc::from("Error"),
        ];
        strings.push(Arc::from("packed"));
        strings.push(Arc::from("streamable"));
        strings.push(Arc::from("clone"));
        strings.push(Arc::from("codec"));
        strings.extend(
            [
                "via",
                "to",
                "from",
                "removed",
                "steps",
                "Simd",
                "inert",
                "cross",
                "cold",
                "pkg",
                "noalloc",
                "noalloc_drop",
                "limit",
                "forever",
                "was",
            ]
            .map(Arc::from),
        );
        let mut single = empty_single();
        let mut short = FxHashMap::default();
        let mut short16 = FxHashMap::default();
        for (i, s) in strings.iter().enumerate().skip(1) {
            if let [b] = s.as_bytes() {
                if b.is_ascii() {
                    single[*b as usize] = Symbol(i as u32);
                }
            } else if let Some(k) = pack_short(s.as_bytes()) {
                short.insert(k, Symbol(i as u32));
            } else if let Some(k) = pack_short16(s.as_bytes()) {
                short16.insert(k, Symbol(i as u32));
            }
        }
        Self {
            single,
            short,
            short16,
            index: strings
                .iter()
                .enumerate()
                .skip(1)
                .filter(|(_, s)| !s.is_empty())
                .map(|(i, s)| (s.clone(), Symbol(i as u32)))
                .collect(),
            strings: strings.into(),
            has_pkg_qualifier: false,
        }
    }
}
impl Symbols {
    pub fn reserve_for_source(&mut self, bytes: usize) {
        let additional = (bytes / 32).max(64);
        let needed = self.index.len().saturating_add(additional);
        if self.index.capacity() < needed {
            self.index.reserve(needed - self.index.len());
        }
        let needed_short = self.short.len().saturating_add(additional);
        if self.short.capacity() < needed_short {
            self.short.reserve(needed_short - self.short.len());
        }
        let needed_short16 = self.short16.len().saturating_add(additional / 2);
        if self.short16.capacity() < needed_short16 {
            self.short16.reserve(needed_short16 - self.short16.len());
        }
    }
    pub fn publish(
        &self,
        writer: &mut impl hirsel_core_ids::published::Publisher,
    ) -> std::io::Result<Self> {
        let known = Self::default();
        Ok(Self {
            strings: writer.indexed_table(&self.strings)?,
            index: known.index,
            short: known.short,
            short16: known.short16,
            single: known.single,
            has_pkg_qualifier: false,
        })
    }
    pub fn publish_outward(
        &self,
        writer: &mut impl hirsel_core_ids::published::Publisher,
        outward: &[bool],
        indexed: &[bool],
    ) -> std::io::Result<Self> {
        let known = Self::default();
        Ok(Self {
            strings: writer.outward_indexed_table(&self.strings, outward, indexed)?,
            index: known.index,
            short: known.short,
            short16: known.short16,
            single: known.single,
            has_pkg_qualifier: false,
        })
    }
    #[inline(always)]
    pub fn has_own_pkg_qualifier(&self) -> bool {
        self.has_pkg_qualifier
    }
    #[inline]
    pub fn intern(&mut self, text: &str) -> Symbol {
        let bytes = text.as_bytes();
        let len = bytes.len();
        if len == 1 {
            let b = bytes[0];
            if b.is_ascii() {
                let s = self.single[b as usize];
                if s != sym::NONE {
                    return s;
                }
                let id = self.intern_slow(text, None, None);
                self.single[b as usize] = id;
                return id;
            }
        } else if len <= 8 {
            if let Some(key) = pack_short(bytes) {
                if let Some(&id) = self.short.get(&key) {
                    return id;
                }
                return self.intern_slow(text, Some(key), None);
            }
        } else if len <= 16 {
            if let Some(key) = pack_short16(bytes) {
                if let Some(&id) = self.short16.get(&key) {
                    return id;
                }
                return self.intern_slow(text, None, Some(key));
            }
        }
        if let Some(id) = fixed_symbol(text) {
            return id;
        }
        if let Some(&id) = self.index.get(text) {
            return id;
        }
        self.intern_slow(text, None, None)
    }
    #[cold]
    #[inline(never)]
    fn intern_slow(&mut self, text: &str, short8: Option<u64>, short16: Option<u128>) -> Symbol {
        if let Some(id) = fixed_symbol(text) {
            if let Some(k) = short8 {
                self.short.insert(k, id);
            } else if let Some(k) = short16 {
                self.short16.insert(k, id);
            }
            return id;
        }
        if let Some(&id) = self.index.get(text) {
            if let Some(k) = short8 {
                self.short.insert(k, id);
            } else if let Some(k) = short16 {
                self.short16.insert(k, id);
            }
            return id;
        }
        if text.starts_with("pkg$") {
            self.has_pkg_qualifier = true;
        }
        let id = if let Some(row) = self.strings.find_published(text) {
            let id = Symbol(row);
            self.index.insert(Arc::from(text), id);
            id
        } else {
            let id = Symbol(
                self.strings
                    .len()
                    .try_into()
                    .expect("symbol table exceeds address space"),
            );
            let text: Arc<str> = Arc::from(text);
            self.strings.push(text.clone());
            self.index.insert(text, id);
            id
        };
        if let Some(k) = short8 {
            self.short.insert(k, id);
        } else if let Some(k) = short16 {
            self.short16.insert(k, id);
        }
        id
    }
    #[inline]
    pub fn find(&self, text: &str) -> Option<Symbol> {
        let bytes = text.as_bytes();
        let len = bytes.len();
        if len == 1 && bytes[0].is_ascii() {
            let s = self.single[bytes[0] as usize];
            if s != sym::NONE {
                return Some(s);
            }
        } else if len <= 8 {
            if let Some(key) = pack_short(bytes)
                && let Some(&id) = self.short.get(&key)
            {
                return Some(id);
            }
        } else if len <= 16
            && let Some(key) = pack_short16(bytes)
            && let Some(&id) = self.short16.get(&key)
        {
            return Some(id);
        }
        self.index
            .get(text)
            .copied()
            .or_else(|| self.strings.find_published(text).map(Symbol))
    }
    #[inline(always)]
    pub fn text(&self, id: Symbol) -> &str {
        &self.strings[id.0 as usize]
    }
    pub fn len(&self) -> usize {
        self.strings.len()
    }
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}
#[inline(always)]
pub(crate) fn fixed_symbol(text: &str) -> Option<Symbol> {
    Some(match text {
        "_" => sym::UNDERSCORE,
        "steps" => sym::STEPS,
        "fn" => sym::FN,
        "let" => sym::LET,
        "mut" => sym::MUT,
        "match" => sym::MATCH,
        "if" => sym::IF,
        "else" => sym::ELSE,
        "loop" => sym::LOOP,
        "while" => sym::WHILE,
        "for" => sym::FOR,
        "in" => sym::IN,
        "break" => sym::BREAK,
        "continue" => sym::CONTINUE,
        "return" => sym::RETURN,
        "take" => sym::TAKE,
        "copy" => sym::COPY,
        "view" => sym::VIEW,
        "type" => sym::TYPE,
        "resource" => sym::RESOURCE,
        "scoped" => sym::SCOPED,
        "region" => sym::REGION,
        "bound" => sym::BOUND,
        "pub" => sym::PUB,
        "opaque" => sym::OPAQUE,
        "const" => sym::CONST,
        "where" => sym::WHERE,
        "true" => sym::TRUE,
        "false" => sym::FALSE,
        "bytes" => sym::BYTES,
        "drop" => sym::DROP,
        "compact" => sym::COMPACT,
        "test" => sym::TEST,
        "grant" => sym::GRANT,
        "own" => sym::OWN,
        "send" => sym::SEND,
        "waits" => sym::WAITS,
        "plain" => sym::PLAIN,
        "shareable" => sym::SHAREABLE,
        "key" => sym::KEY,
        "ordered" => sym::ORDERED,
        "integer" => sym::INTEGER,
        "float" => sym::FLOAT,
        "Inline" => sym::INLINE,
        "Simd" => sym::SIMD,
        "bool" => sym::BOOL,
        "char" => sym::CHAR,
        "u8" => sym::U8,
        "u16" => sym::U16,
        "u32" => sym::U32,
        "u64" => sym::U64,
        "i8" => sym::I8,
        "i16" => sym::I16,
        "i32" => sym::I32,
        "i64" => sym::I64,
        "f32" => sym::F32,
        "f64" => sym::F64,
        "None" => sym::NONE_VARIANT,
        "Some" => sym::SOME_VARIANT,
        "Ok" => sym::OK_VARIANT,
        "Error" => sym::ERROR_VARIANT,
        "packed" => sym::PACKED,
        "streamable" => sym::STREAMABLE,
        "clone" => sym::CLONE,
        "codec" => sym::CODEC,
        "inert" => sym::INERT,
        "via" => sym::VIA,
        "to" => sym::TO,
        "from" => sym::FROM,
        "removed" => sym::REMOVED,
        "cross" => sym::CROSS,
        "cold" => sym::COLD,
        "pkg" => sym::PKG,
        "noalloc" => sym::NOALLOC,
        "noalloc_drop" => sym::NOALLOC_DROP,
        "limit" => sym::LIMIT,
        "forever" => sym::FOREVER,
        "was" => sym::WAS,
        _ => return None,
    })
}

pub fn keyword_symbol(s: Symbol) -> bool {
    matches!(
        s,
        sym::FN
            | sym::LET
            | sym::MUT
            | sym::MATCH
            | sym::IF
            | sym::ELSE
            | sym::LOOP
            | sym::WHILE
            | sym::FOR
            | sym::IN
            | sym::BREAK
            | sym::CONTINUE
            | sym::RETURN
            | sym::TAKE
            | sym::COPY
            | sym::VIEW
            | sym::TYPE
            | sym::RESOURCE
            | sym::SCOPED
            | sym::REGION
            | sym::PUB
            | sym::OPAQUE
            | sym::CONST
            | sym::WHERE
            | sym::TRUE
            | sym::FALSE
            | sym::BYTES
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ids::{
        ContentHash,
        published::{Descriptor, Reader, Source, encode_row},
    };
    use std::{
        io,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Names {
        rows: Vec<Vec<u8>>,
        lookups: AtomicUsize,
        reads: AtomicUsize,
    }
    impl Source for Names {
        fn row(&self, _: Descriptor, index: u32) -> io::Result<Vec<u8>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(self.rows[index as usize].clone())
        }
        fn find(&self, _: Descriptor, key: &[u8]) -> io::Result<Option<u32>> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            Ok(self
                .rows
                .iter()
                .position(|row| row == key)
                .map(|i| i as u32))
        }
    }

    #[test]
    fn reopened_symbols_keep_reserved_names_without_product_lookups() {
        let mut original = Symbols::default();
        let library = original.intern("library_name");
        let names = Arc::new(Names {
            rows: original
                .strings
                .iter()
                .map(|name| encode_row(name).unwrap())
                .collect(),
            lookups: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
        });
        let descriptor = Descriptor {
            namespace: ContentHash([173; 32]),
            table: 0,
            len: original.len() as u32,
        };
        let reader = Reader::new(descriptor.namespace, names.clone());
        let mut published = Symbols {
            strings: reader.table(descriptor).unwrap(),
            index: FxHashMap::default(),
            short: FxHashMap::default(),
            short16: FxHashMap::default(),
            single: original.single,
            has_pkg_qualifier: false,
        };
        let own = published.intern("own_name");
        let wire = serde_json::to_value(&published).unwrap();
        let mut reopened: Symbols = reader.decode(|| serde_json::from_value(wire).unwrap());
        names.lookups.store(0, Ordering::Relaxed);
        for (name, id) in &original.index {
            if *id != library {
                assert_eq!(reopened.intern(name), *id);
            }
        }
        assert_eq!(names.lookups.load(Ordering::Relaxed), 0);
        assert_eq!(reopened.intern("own_name"), own);
        assert_eq!(reopened.intern("library_name"), library);
        assert_eq!(names.reads.load(Ordering::Relaxed), 0);
        assert_eq!(reopened.text(library), "library_name");
        assert_eq!(names.reads.load(Ordering::Relaxed), 1);
        assert_eq!(reopened.index.get("library_name"), Some(&library));
        assert_eq!(reopened.intern("library_name"), library);
        assert_eq!(names.lookups.load(Ordering::Relaxed), 1);
        let fresh = reopened.intern("fresh_name");
        assert_eq!(fresh, Symbol(own.0 + 1));
        assert_eq!(reopened.intern("fresh_name"), fresh);
        assert_eq!(reopened.text(fresh), "fresh_name");
        assert_eq!(names.lookups.load(Ordering::Relaxed), 2);
    }
}
