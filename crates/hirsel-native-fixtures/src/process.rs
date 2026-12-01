use std::path::{Path, PathBuf};

pub fn harness() -> PathBuf {
    crate::workspace()
        .join(std::env::var_os("HIRSEL_REQUEST_TEST_HARNESS").expect("CLI request test harness"))
        .canonicalize()
        .unwrap()
}

pub const CHILD_MARK: &str = "\u{1}request-child\n";
pub fn tape_request_command(args: &[String], directory: &Path) -> std::process::Command {
    request_command_at(&harness(), args, directory)
}

pub fn request_command_at(
    executable: &Path,
    args: &[String],
    directory: &Path,
) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command
        .args([
            "--exact",
            "native::tests::process::request_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("REQUEST_CHILD_ARGS", serde_json::to_string(args).unwrap())
        .current_dir(directory);
    // A `hirsel prof` request hands its job to the profiler an installation
    // ships; the test gives the child its built profiler instead.
    if let Some(profiler) = std::env::var_os("HIRSEL_PROF_HELPER") {
        let profiler = crate::workspace().join(profiler).canonicalize().unwrap();
        command.env("HIRSEL_PROF_HELPER", profiler);
    }
    command
}

/// Exercise the real CLI request in the existing process child harness.
pub fn tape_request(args: &[String], directory: &Path) -> (Option<i32>, String, String) {
    tape_request_output(tape_request_command(args, directory))
}
/// Run a prepared request child and split its output after the child mark.
pub fn tape_request_output(mut command: std::process::Command) -> (Option<i32>, String, String) {
    let output = command.output().unwrap();
    let after = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let at = text.find(CHILD_MARK).expect("request child started") + CHILD_MARK.len();
        text[at..].to_owned()
    };
    (
        output.status.code(),
        after(&output.stdout),
        after(&output.stderr),
    )
}
/// Start the resident laws' server in `directory` under `runtime`, and wait
/// until it listens.
pub fn start_resident(
    runtime: &Path,
    directory: &Path,
    shared: impl Fn(&mut std::process::Command),
) -> std::process::Child {
    start_resident_serving(runtime, directory, &[], shared)
}

/// [`start_resident`], with `serve`'s options after `hirsel serve`.
pub fn start_resident_serving(
    runtime: &Path,
    directory: &Path,
    serve: &[&str],
    shared: impl Fn(&mut std::process::Command),
) -> std::process::Child {
    let mut server = std::process::Command::new(harness());
    server
        .args([
            "--exact",
            "native::tests::resident_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("REQUEST_CHILD_ARGS", "[]")
        .env("RESIDENT_CHILD", "1")
        .env(
            "RESIDENT_CHILD_SERVE",
            serde_json::to_string(serve).unwrap(),
        )
        .env("XDG_RUNTIME_DIR", runtime)
        .env("PWD", directory)
        .current_dir(directory)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    shared(&mut server);
    let mut server = server.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    // The server names its socket from its toolchain (resident.rs); the
    // law's runtime directory holds only this server's, so wait for any.
    let sockets = runtime.join("hirsel");
    let listening = || {
        std::fs::read_dir(&sockets).is_ok_and(|mut entries| {
            entries.any(|entry| {
                entry.is_ok_and(|entry| entry.path().extension().is_some_and(|ext| ext == "sock"))
            })
        })
    };
    while !listening() {
        assert!(
            server.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline,
            "the server did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    server
}

/// Stop the resident laws' server under `runtime`.
pub fn stop_resident(runtime: &Path, directory: &Path, mut server: std::process::Child) {
    let mut stop = tape_request_command(&["serve".into(), "--stop".into()], directory);
    stop.env("XDG_RUNTIME_DIR", runtime);
    let (stopped, stdout, stderr) = tape_request_output(stop);
    assert_eq!(stopped, Some(0), "{stdout}\n{stderr}");
    assert!(server.wait().unwrap().success());
}
