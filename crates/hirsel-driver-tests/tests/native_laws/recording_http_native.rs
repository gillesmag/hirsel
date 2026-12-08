fn assert_http_output_export(
    invoke: &impl Fn(&str, &[&str]) -> Vec<String>,
    directory: &Path,
    tape: &Path,
    wire: &[u8],
    fast_reply_len: usize,
    stdout_bytes: usize,
    engine: &str,
) {
    let export = directory.join(format!("{engine}-output"));
    let bytes = (wire.len() + stdout_bytes).to_string();
    let args = invoke(
        "tape replay",
        &[
            "--tape",
            tape.to_str().unwrap(),
            "--outputs",
            export.to_str().unwrap(),
            "--outputs-max-bytes",
            &bytes,
            "--outputs-max-files",
            "3",
        ],
    );
    let (code, _, err) = hirsel_native_fixtures::process::tape_request(&args, directory);
    assert_eq!(code, Some(0), "{engine}: {err}");
    let mut connections: Vec<_> = std::fs::read_dir(&export)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_name().as_encoded_bytes().starts_with(b"socket-"))
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .collect();
    connections.sort();
    let mut expected = vec![
        wire[..fast_reply_len].to_vec(),
        wire[fast_reply_len..].to_vec(),
    ];
    expected.sort();
    assert_eq!(connections, expected);
    let refused = directory.join(format!("{engine}-refused"));
    let args = invoke(
        "tape replay",
        &[
            "--tape",
            tape.to_str().unwrap(),
            "--outputs",
            refused.to_str().unwrap(),
            "--outputs-max-files",
            "2",
        ],
    );
    let (code, _, err) = hirsel_native_fixtures::process::tape_request(&args, directory);
    assert_ne!(code, Some(0), "{engine}: {err}");
    assert!(
        err.contains("output export exceeds --outputs-max-files (2)"),
        "{engine}: {err}"
    );
    assert!(!refused.exists());
}
