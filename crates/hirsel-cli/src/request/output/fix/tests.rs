use hirsel_native_fixtures::PackageLaw;
use serde_json::Value;

#[test]
fn maybe_moves_owned_arguments_and_clones_borrowed_places() {
    let law = PackageLaw::new();
    law.app("app", "");
    let libraries = law.libraries.to_str().unwrap();
    let source = "\
type Inbox { items: List[u64] }
fn eat(take xs: List[u64]) {}
fn borrowed(mut xs: List[u64]) { eat(mut xs) }
fn owned(take ys: List[u64]) { eat(mut ys) }
fn projected(mut inbox: Inbox) { eat(mut inbox.items) }
";
    let expected = "\
type Inbox { items: List[u64] }
fn eat(take xs: List[u64]) {}
fn borrowed(mut xs: List[u64]) { eat(clone(xs)) }
fn owned(take ys: List[u64]) { eat(take ys) }
fn projected(mut inbox: Inbox) { eat(clone(inbox.items)) }
";
    law.write("app/main.hirsel", source);
    let stdout =
        PackageLaw::pass(law.run(&["fix", "app", "--maybe", "--json", "--libraries", libraries]));
    let reply: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(reply["result"]["check"]["accepted"], true);
    assert_eq!(
        std::fs::read_to_string(law.path("app/main.hirsel")).unwrap(),
        expected
    );
}

#[test]
fn maybe_leaves_a_possible_sink_reorder_for_the_author() {
    let law = PackageLaw::new();
    law.app(
        "app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    let libraries = law.libraries.to_str().unwrap();
    let source = "\
fn f(c: std.codec.Codec[String], value: String, mut out: Bytes) {
    let _ = std.codec.encode(c, value, mut out)
}
";
    law.write("app/main.hirsel", source);
    let (status, stdout, stderr) =
        law.run(&["fix", "app", "--maybe", "--json", "--libraries", libraries]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert_eq!(
        std::fs::read_to_string(law.path("app/main.hirsel")).unwrap(),
        source
    );
    let reply: Value = serde_json::from_str(&stdout).unwrap();
    let diagnostics = reply["result"]["check"]["diagnostics"].as_array().unwrap();
    for (declared, required) in [("unmarked", "mut"), ("mut", "view")] {
        assert!(
            diagnostics.iter().any(|row| row["rule"] == "OWN-7"
                && row["declared"] == declared
                && row["required"] == required
                && row["fixes"] == serde_json::json!([])),
            "{stdout}"
        );
    }

    let reordered = source.replace("encode(c, value, mut out)", "encode(c, mut out, value)");
    law.write("app/main.hirsel", reordered);
    PackageLaw::pass(law.run(&["check", "app"]));
}
