#[test]
fn foreign_thread_pin_refusals() {
    let law = PackageLaw::new();
    let fixture = law.libraries.join("front/cases/ffi/pins");
    for member in ["", "bad", "both", "embed", "right"] {
        for file in std::fs::read_dir(fixture.join(member)).unwrap() {
            let file = file.unwrap();
            if file.file_type().unwrap().is_file() {
                let path = file.path();
                let relative = path.strip_prefix(&fixture).unwrap();
                law.write(
                    Path::new("pins").join(relative).to_str().unwrap(),
                    std::fs::read(path).unwrap(),
                );
            }
        }
    }

    // FFI-7: a stack call in an Own interface would run on its caller's thread.
    let (header_status, header_out, header_err) = law.run(&["check", "pins/bad"]);
    // FFI-7: checking each package alone loses a second Initial claim.
    let (both_status, both_out, both_err) = law.run(&[
        "build",
        "pins/both",
        "--grant",
        "Foreign=local/right@1/api/Right",
        "--grant",
        "Foreign=local/both@1/main/Left",
    ]);
    // FFI-7: an embedded build cannot take the host's initial thread.
    let (embed_status, embed_out, embed_err) =
        law.run(&["build", "pins/embed", "--emit", "staticlib"]);
    let mut failures = Vec::new();
    for (status, out, err, exit, expected) in [
        (
            header_status,
            header_out,
            header_err,
            1,
            "native.hirsel:1:8-12: FFI-7 a function of the pinned interface local/bad@1/main/Owned is waits",
        ),
        (
            both_status,
            both_out,
            both_err,
            2,
            "FFI-7: local/both@1/left and local/right@1/native both claim the initial thread",
        ),
        (
            embed_status,
            embed_out,
            embed_err,
            2,
            "FFI-7: an embedded image cannot claim the initial thread: local/embed@1/main/main reaches local/right@1/native/step",
        ),
    ] {
        if status != Some(exit) || !err.lines().any(|line| line.ends_with(expected)) {
            failures.push(format!("expected {expected}, got {status:?}\n{out}\n{err}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
