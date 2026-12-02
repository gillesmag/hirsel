use super::PackageLaw;

#[test]
fn package_codec_uses_a_dependency_projection() {
    let law = PackageLaw::new();
    let std = r#"("std", Toolchain(package: "std", major: 1, authority: []))"#;
    law.write(
        "hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"doc\"])\n",
    );
    law.library(
        "doc",
        "local/doc",
        "1.0.0",
        r#"
pub opaque type Doc: codec via Bytes(to: canonical, from: admit) {
    raw: Bytes
}

pub fn canonical(d: Doc) -> View[Bytes] in d {
    view d.raw
}

pub fn admit(take b: Bytes) -> Result[Doc, ()] {
    if list.len(b) == 0 {
        return Error(())
    }
    Ok(Doc(raw: take b))
}
"#,
        &format!("dependencies: [{std}],"),
    );
    law.app("app", &format!(r#"dependencies: [{std}, ("doc", Path(package: "local/doc", major: 1, path: "../doc", authority: []))],"#));
    let app = r#"
fn write(x: doc.Doc, out: std.codec.Sink) -> Result[(), std.codec.EncodeError] {
    std.codec_sink.write_bytes(doc.canonical(x), out)
}

fn describe(mut s: std.codec.Schema, _c: std.codec.Codec[doc.Doc]) -> Result[(), std.codec.EncodeError] {
    std.codec.schema_list(mut s, std.codec.of_u8())?
    Ok(())
}

fn read(b: Bytes, mut at: u64) -> Result[doc.Doc, std.codec.DecodeError] {
    let start = at
    let raw = std.codec.take_bytes(b, mut at)?
    Ok(doc.admit(take raw) ?=> |_| Value(start))
}

pub fn main() -> Result[(), Exit] {
    let document = result.unwrap(doc.admit(b"ok"))
    let derived: std.codec.Codec[doc.Doc] = std.codec.of()
    let authored = std.codec.make(code.describe(write), code.describe(read), code.describe(describe), 4)
    let mut a: Bytes = list.new()
    let mut b: Bytes = list.new()
    result.unwrap(std.codec.encode(derived, mut a, document))
    result.unwrap(std.codec.encode(authored, mut b, document))
    let encoded = b"\x02\x00\x00\x00ok"
    let good = match std.codec.decode(authored, encoded) {
        Ok(result) => doc.canonical(result) == b"ok",
        Error(_) => false
    }
    let refused = match std.codec.decode(derived, b"\x00\x00\x00\x00") {
        Error(Value(0)) => true,
        _ => false
    }
    if a == encoded && b == encoded && good && refused { Ok(()) } else { Error(Exit(status: 1)) }
}
"#;
    law.write("app/main.hirsel", app);
    PackageLaw::pass(law.run(&["run", "app", "--backend", "cranelift"]));

    let undeclared_projection = r#"
fn unchecked_view(x: doc.Doc) -> View[Bytes] in x {
    doc.canonical(x)
}

fn rejected(x: doc.Doc, out: std.codec.Sink) -> Result[(), std.codec.EncodeError] {
    std.codec_sink.write_bytes(unchecked_view(x), out)
}
"#;
    law.write("app/main.hirsel", format!("{app}\n{undeclared_projection}"));
    let (status, _, error) = law.run(&["check", "app"]);
    assert_eq!(status, Some(1), "{error}");
    assert!(
        error.contains("SEM-10 a codec walk may inspect fields"),
        "{error}"
    );
}
