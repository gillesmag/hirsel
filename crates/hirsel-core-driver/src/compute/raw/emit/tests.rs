use super::*;

#[test]
fn closed_calls_and_drops_keep_only_unproved_status_branches() {
    let module = text::parse(include_str!("tests/status.core")).unwrap();
    let profile = ComputeProfile {
        memory_pages: 4,
        stack_bytes: 4096,
        cleanup_bytes: 4096,
    };
    let frames = Frames::new(&module, profile).unwrap();
    let c = program(
        &module,
        &[],
        profile,
        Boundary::Words,
        &Revisions::new(),
        &frames,
    )
    .unwrap();
    let body = |i| {
        c.split_once(&format!("static void step{i}(Frame *frame) {{"))
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0
    };
    for i in [3, 4, 5, 6, 7, 9] {
        let text = body(i);
        eprintln!(
            "step{i}: {} resume status tests, {} C bytes",
            text.matches("if (invocation.failed)").count(),
            text.len()
        );
        assert!(
            text.contains("frame->pc = ") && text.contains("goto resume"),
            "{text}"
        );
    }
    assert!(body(2).contains("invocation.stack_used > invocation.stack_limit"));
    for i in [4, 5, 7, 9] {
        assert!(body(i).contains("if (invocation.failed)"), "step{i}");
    }
    assert!(c.contains("d->failed |= invocation.failed"));
    let root = module.identity(module.functions[6].instance);
    let mechanical = program(
        &module,
        &[root],
        profile,
        Boundary::Words,
        &Revisions::new(),
        &frames,
    )
    .unwrap();
    let glue = |source: &str| {
        let start = source
            .find("typedef struct { unsigned kind, aux; addr at; word index, limit; } DropItem;")
            .unwrap();
        let end = source[start..]
            .find("\ntypedef struct { Frame header;")
            .unwrap();
        end
    };
    eprintln!(
        "C cleanup worklist bytes, mixed {} and mechanical {}",
        glue(&c),
        glue(&mechanical)
    );
    for i in [3, 6] {
        assert!(!body(i).contains("if (invocation.failed)"), "step{i}");
    }
    assert!(!mechanical.contains("d->failed"));
    assert!(mechanical.contains("invocation.failed = 0;\npop(frame);"));
}
