/// Bug: `hirsel run` of a `main` that returns `Error(e)` exited 1 with no
/// output, and then with only the driver's outcome line, so the value that
/// said what went wrong was lost. PROG-3: the run writes `error: ` and `e` as
/// Hirsel source, a `Secret` as `[secret]`, on both engines' entry glue.
#[test]
fn run_writes_main_error_value_then_names_the_outcome() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    let types = "type ServeError = Configuration | Bind(port: u16)\n\
        type AppError = Serve(ServeError) | Config(file: String, key: Secret)\n";
    let cases = [
        (
            r#"pub fn main() -> Result[(), AppError] {
    let b = string.into_bytes(string.from("pencil"))
    let key = result.unwrap(secret.seal(take b, string.from("tls_send(beta.test)")))
    Error(Config(file: "a\tb.conf", key: key))
}
"#,
            r#"error: Config(file: "a\tb.conf", key: [secret])"#,
        ),
        (
            "pub fn main() -> Result[(), AppError] { Error(Serve(Configuration)) }\n",
            "error: Serve(Configuration)",
        ),
    ];
    for (main, line) in cases {
        law.write("app/main.hirsel", &format!("{types}{main}"));
        for engine in ["cranelift", "llvm"] {
            let (status, stdout, stderr) = law.run(&["run", "app", "--backend", engine]);
            assert_eq!(status, Some(1), "{engine}: {stdout}\n{stderr}");
            let stderr: Vec<_> = stderr
                .lines()
                .filter(|line| !line.starts_with("hirsel: created hirsel.lock"))
                .collect();
            assert_eq!(
                stderr,
                [line, "hirsel: main returned an error, exit status 1"],
                "{engine}"
            );
        }
    }
}

include!("test_run_pass_native.rs");

include!("test_run_simulation_native.rs");
