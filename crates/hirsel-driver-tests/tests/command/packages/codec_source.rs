//! L-D2 (store desk S1): `std.codec_source.source` prints declarations whose codecs have the
//! fingerprints of the schemas it read, and `std.codec_source.tokens` prints `schema` token functions
//! that compile, named by the identifier rule. The real bug: a printer that drops a tombstone,
//! reorders an entry, mis-spells a type expression or a cross-module reference, or prints a
//! `via` as its written type, generates a declaration that compiles but whose fingerprint
//! differs, so `codec.resolve` refuses every stored row. The oracle is the compiler's own
//! derivation of the random declarations; the printed text is compiled again at the same
//! package and module path and only fingerprints are compared.
use crate::PackageLaw;
use std::fmt::Write as _;

const STD: &str = r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#;

// A stand-in for desk@1's two token types, which S4b provides.
const DESK: &str = "pub type Table[K, V] { name: String, key: Option[K], value: Option[V] }
pub type Index[J, K, V] { name: String, join: Option[J], key: Option[K], value: Option[V] }
pub fn table[K, V](take name: String) -> Table[K, V] { Table(name: take name, key: None, value: None) }
pub fn index[J, K, V](take name: String) -> Index[J, K, V] {
    Index(name: take name, join: None, key: None, value: None)
}
";

// Catalog names and the functions the identifier rule names them, derived by hand: kept
// names first, then lowering, `n_` before a digit, `_` after a keyword, `_2` on a clash.
const TOKENS: [(&str, &str, bool); 6] = [
    ("orders", "orders", false),
    ("Orders", "orders_2", false),
    ("orders by-Status", "orders_by_status", true),
    ("1st", "n_1st", false),
    ("fn", "fn_", true),
    ("a\"b\\c", "a_b_c", false),
];

struct Gen(u64);

impl Gen {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len() as u64) as usize]
    }

    // A codec type expression over the atoms, Bytes, the std containers and the earlier types.
    fn ty(&mut self, depth: u32, earlier: usize) -> String {
        const ATOMS: [&str; 14] = [
            "bool", "char", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64",
            "String", "Bytes",
        ];
        let roll = if depth >= 3 { 0 } else { self.below(8) };
        match roll {
            0 | 1 | 2 => self.pick(&ATOMS).to_owned(),
            3 if earlier > 0 => format!("T{}", self.below(earlier as u64)),
            3 | 4 => format!("List[{}]", self.ty(depth + 1, earlier)),
            5 => format!(
                "Map[{}, {}]",
                self.pick(&["u64", "String", "i32"]),
                self.ty(depth + 1, earlier)
            ),
            6 => match self.below(2) {
                0 => format!("Option[{}]", self.ty(depth + 1, earlier)),
                _ => format!(
                    "Result[{}, {}]",
                    self.ty(depth + 1, earlier),
                    self.ty(depth + 1, earlier)
                ),
            },
            _ => {
                let n = 2 + self.below(2);
                let parts: Vec<String> = (0..n).map(|_| self.ty(depth + 1, earlier)).collect();
                format!("({})", parts.join(", "))
            }
        }
    }

    fn declaration(&mut self, i: usize) -> String {
        match self.below(7) {
            0..=2 => {
                let n = 1 + self.below(4);
                let live = self.below(n);
                let fields: Vec<String> = (0..n)
                    .map(|f| {
                        let removed = f != live && self.below(4) == 0;
                        let ty = self.ty(0, i);
                        format!("{}f{f}: {ty}", if removed { "removed " } else { "" })
                    })
                    .collect();
                format!(
                    "pub type T{i}: codec {{\n    {}\n}}\n",
                    fields.join(",\n    ")
                )
            }
            3..=5 => {
                let n = 1 + self.below(4);
                let live = self.below(n);
                let variants: Vec<String> = (0..n)
                    .map(|v| {
                        let removed = v != live && self.below(4) == 0;
                        let width = self.below(3);
                        let payload: Vec<String> = (0..width).map(|_| self.ty(0, i)).collect();
                        // A lone unit variant keeps `()`, or the type is an alias (LANG-9).
                        let payload = if payload.is_empty() && n > 1 {
                            String::new()
                        } else {
                            format!("({})", payload.join(", "))
                        };
                        format!("{}T{i}V{v}{payload}", if removed { "removed " } else { "" })
                    })
                    .collect();
                format!("pub type T{i}: codec = {}\n", variants.join("\n    | "))
            }
            _ => {
                let written = self.ty(1, i);
                format!(
                    "pub type T{i}: codec via {written} (to: text_{i}, from: parse_{i}) {{ held: {written} }}
fn text_{i}(x: T{i}) -> View[{written}] in x {{ view x.held }}
fn parse_{i}(take held: {written}) -> Result[T{i}, ()] {{ Ok(T{i}(held: take held)) }}
"
                )
            }
        }
    }
}

fn codec_of(i: usize) -> String {
    format!("result.unwrap(std.codec.describe(of_{i}()))")
}

// Each root's fingerprint as `fp <i> <decimal>` lines.
fn fingerprints(count: usize) -> String {
    let mut body = String::new();
    for i in 0..count {
        writeln!(
            body,
            "    string.push(mut text, \"fp {i} \")
    string.push_uint(mut text, result.unwrap(std.codec.schema_fingerprint(of_{i}())), 10, 0, '0')
    string.push(mut text, \"\\n\")"
        )
        .unwrap();
    }
    body
}

fn accessors(count: usize) -> String {
    (0..count)
        .map(|i| format!("fn of_{i}() -> std.codec.Codec[T{i}] {{ std.codec.of() }}\n"))
        .collect()
}

#[test]
fn codec_source_round_trip() {
    for seed in [0x9e37_79b9_7f4a_7c15u64, 0x2545_f491_4f6c_dd1d] {
        round_trip(seed, 24);
    }
}

fn round_trip(seed: u64, count: usize) {
    let mut g = Gen(seed);
    let declarations: String = (0..count).map(|i| g.declaration(i)).collect();
    let law = PackageLaw::new();
    let manifest = |dir: &str, desk: bool| {
        let sources = if desk {
            r#"sources: [("main.hirsel", "main"), ("desk.hirsel", "desk")], "#
        } else {
            r#"sources: [("main.hirsel", "main")], "#
        };
        law.manifest(dir, "local/app", "1.0.0", &format!("{sources}{STD}"));
    };

    let mut schemas = String::new();
    for i in 0..count {
        writeln!(schemas, "    list.push(mut schemas, {})", codec_of(i)).unwrap();
    }
    let mut tokens = String::new();
    for (k, (name, _, index)) in TOKENS.iter().enumerate() {
        let root = k % count;
        let join = if *index {
            "Some(result.unwrap(std.codec.describe(std.codec.of_string())))"
        } else {
            "None"
        };
        writeln!(
            tokens,
            "    list.push(mut tokens, std.codec_source.Token(name: {name:?}, join: {join}, key: result.unwrap(std.codec.describe(std.codec.of_u64())), value: {}))",
            codec_of(root)
        )
        .unwrap();
    }
    let first = format!(
        "{declarations}
{accessors}
pub fn main(out: Stdout) -> Result[(), Exit] {{
    let mut text = string.new()
{fps}    let mut schemas: List[std.codec.Schema] = list.new()
{schemas}    for m in result.unwrap(std.codec_source.source(schemas)) {{
        string.push(mut text, \"module \")
        string.push(mut text, m.package)
        string.push(mut text, \" \")
        string.push(mut text, m.module)
        string.push(mut text, \"\\n\")
        string.push(mut text, m.text)
        string.push(mut text, \"end\\n\")
    }}
    let mut tokens: List[std.codec_source.Token] = list.new()
{tokens}    string.push(mut text, \"tokens\\n\")
    string.push(mut text, result.unwrap(std.codec_source.tokens(tokens, \"local/app\", \"main\")))
    string.push(mut text, \"end\\n\")
    result.unwrap(stdout.write(out, text))
    Ok(())
}}
",
        accessors = accessors(count),
        fps = fingerprints(count),
    );
    manifest("first", false);
    law.write("first/main.hirsel", &first);
    let printed = PackageLaw::pass(law.run(&[
        "run",
        "first",
        "--backend",
        "cranelift",
        "--grant",
        "Stdout",
    ]));

    let mut written = std::collections::BTreeMap::new();
    let mut module = String::new();
    let mut lines = printed.lines();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("fp ") {
            let (i, fp) = rest.split_once(' ').unwrap();
            written.insert(i.to_owned(), fp.to_owned());
        } else if let Some(rest) = line.strip_prefix("module ") {
            assert_eq!(rest, "local/app main", "{printed}");
            for line in lines.by_ref().take_while(|line| *line != "end") {
                writeln!(module, "{line}").unwrap();
            }
        } else if line == "tokens" {
            for line in lines.by_ref().take_while(|line| *line != "end") {
                writeln!(module, "{line}").unwrap();
            }
        }
    }
    assert_eq!(written.len(), count, "{printed}");

    let calls: String = TOKENS
        .iter()
        .map(|(_, function, _)| format!("    let _ = {function}()\n"))
        .collect();
    let second = format!(
        "{module}
{accessors}
pub fn main(out: Stdout) -> Result[(), Exit] {{
{calls}    let mut text = string.new()
{fps}    result.unwrap(stdout.write(out, text))
    Ok(())
}}
",
        accessors = accessors(count),
        fps = fingerprints(count),
    );
    manifest("second", true);
    law.write("second/main.hirsel", &second);
    law.write("second/desk.hirsel", DESK);
    let reread = PackageLaw::pass(law.run(&[
        "run",
        "second",
        "--backend",
        "cranelift",
        "--grant",
        "Stdout",
    ]));
    let mut again = std::collections::BTreeMap::new();
    for line in reread.lines() {
        let (i, fp) = line.strip_prefix("fp ").unwrap().split_once(' ').unwrap();
        again.insert(i.to_owned(), fp.to_owned());
    }
    assert_eq!(again, written, "seed {seed:#x}\n{first}\n---\n{second}");
}
