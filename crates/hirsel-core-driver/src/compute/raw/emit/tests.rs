use super::*;

#[test]
fn net_permits_connect_refuses_standalone_compute() {
    let module = text::parse(
        "core v1
sig g0 = (u64, u8, u64, u64, u16) -> (u64, u8, u32, u64)
inst n0 = tests@1/net/permits [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: u8, v2: u64, v3: u64, v4: u16):
 v5: u64, v6: u8, v7: u32, v8: u64 = call rt.net_permits_connect g0 (v0,v1,v2,v3,v4) fail b1
 return v5,v6,v7,v8
b1:
 propagate
}",
    )
    .unwrap();
    wf::module(&module).unwrap();
    let profile = ComputeProfile {
        memory_pages: 4,
        stack_bytes: 4096,
        cleanup_bytes: 4096,
    };
    let frames = Frames::new(&module, profile).unwrap();
    let err = program(
        &module,
        &[],
        profile,
        Boundary::Words,
        &Revisions::new(),
        &frames,
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(
        message.starts_with("tests@1/net/permits"),
        "refusal does not name the connect instance: {message}"
    );
    assert!(
        message.ends_with("unavailable compute host operation NetPermitsConnect"),
        "refusal does not report the unavailable host operation: {message}"
    );
}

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
