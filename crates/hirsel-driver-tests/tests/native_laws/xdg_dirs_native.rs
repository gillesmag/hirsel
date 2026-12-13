const XDG_NOTE: &str = "pub fn main(dir: Dir, out: Stdout) -> Result[(), Exit] waits {\n    let mut f = result.unwrap(host.open(dir, \"note\", CreateNew))\n    result.unwrap(host.write(mut f, string.into_bytes(string.from(\"noted\"))))\n    result.unwrap(stdout.write(out, \"ok\"))\n    Ok(())\n}\n";

fn xdg_program(law: &PackageLaw, dir: &str, source: &str) -> PathBuf {
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    law.write("app/main.hirsel", source);
    let (status, stdout, stderr) = law.run(&[
        "build",
        "app",
        "--output",
        "program",
        "--dir",
        dir,
        "--grant",
        "Stdout",
        "--set",
        "build.root_limit=1048576",
    ]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    law.path("program")
}

fn xdg_run(
    law: &PackageLaw,
    program: &Path,
    env: &[(&str, PathBuf)],
    args: &[&str],
) -> (Option<i32>, String) {
    let mut command = Command::new(program);
    command.env_clear().current_dir(law.path("")).args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
#[ignore = "explicit native integration target"]
fn xdg_directory_is_resolved_created_and_granted() {
    let law = PackageLaw::new();
    let program = xdg_program(&law, "xdg-config:app", XDG_NOTE);
    let config = law.path("t/c");
    let (status, stderr) = xdg_run(&law, &program, &[("XDG_CONFIG_HOME", config.clone())], &[]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(std::fs::read(config.join("app/note")).unwrap(), b"noted");
    assert_eq!(mode(&config.join("app")), 0o700);

    let home = law.path("t/h");
    std::fs::create_dir_all(&home).unwrap();
    let env = [
        ("XDG_CONFIG_HOME", PathBuf::from("relative")),
        ("HOME", home.clone()),
    ];
    let (status, stderr) = xdg_run(&law, &program, &env, &[]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(
        std::fs::read(home.join(".config/app/note")).unwrap(),
        b"noted"
    );
    assert_eq!(mode(&home.join(".config/app")), 0o700);
    assert!(!law.path("relative").exists());

    let (status, stderr) = xdg_run(&law, &program, &[], &[]);
    assert_eq!(status, Some(103), "{stderr}");
    assert!(
        stderr.contains("not started: directory grant `xdg-config:app` needs $XDG_CONFIG_HOME or $HOME set to an absolute path"),
        "{stderr}"
    );
}

#[test]
fn xdg_directory_is_not_created_for_a_run_that_does_not_start() {
    let law = PackageLaw::new();
    let source = "pub fn main(dir: Dir, out: Stdout, clock: Clock) -> Result[(), Exit] waits {\n    let _ = host.mono_ns(clock)\n    let _ = dir\n    result.unwrap(stdout.write(out, \"ok\"))\n    Ok(())\n}\n";
    law.app("app", "");
    law.write("app/main.hirsel", source);
    let config = law.path("t/c");
    let mut run = law.command(
        &["run", "app", "--dir", "xdg-config:app", "--grant", "Stdout"],
        "packages",
    );
    run.env("XDG_CONFIG_HOME", &config);
    let (status, _, stderr) = PackageLaw::output(run);
    assert_eq!(status, Some(103), "{stderr}");
    assert!(
        stderr.contains(
            "not started: grant `Clock` for parameter `clock` is not in the run's configuration"
        ),
        "{stderr}"
    );
    assert!(!config.exists(), "{stderr}");
}

#[test]
fn xdg_directory_name_is_refused_at_build() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    law.write("app/main.hirsel", XDG_NOTE);
    let long = format!("xdg-data:{}", "a".repeat(65));
    for dir in [
        "xdg-config:..",
        "xdg-config:a/b",
        "xdg-cache:",
        "xdg-state:.hidden",
        "xdg-data:-flag",
        long.as_str(),
    ] {
        let (status, stdout, stderr) = law.run(&[
            "build",
            "app",
            "--output",
            "program",
            "--dir",
            dir,
            "--grant",
            "Stdout",
            "--set",
            "build.root_limit=1048576",
        ]);
        assert_eq!(status, Some(2), "{dir}: {stdout}\n{stderr}");
        assert!(
            stderr.contains("the application name must match"),
            "{dir}: {stderr}"
        );
        assert!(!law.path("program").exists(), "{dir}");
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn xdg_shaped_relative_path_is_a_path() {
    let law = PackageLaw::new();
    let program = xdg_program(&law, "./xdg-config:x", XDG_NOTE);
    std::fs::create_dir(law.path("xdg-config:x")).unwrap();
    let config = law.path("t/c");
    let (status, stderr) = xdg_run(&law, &program, &[("XDG_CONFIG_HOME", config.clone())], &[]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(
        std::fs::read(law.path("xdg-config:x/note")).unwrap(),
        b"noted"
    );
    assert!(!config.exists());
}

#[test]
#[ignore = "explicit native integration target"]
fn xdg_directory_follows_symlinks_and_refuses_a_dangling_one() {
    let law = PackageLaw::new();
    let program = xdg_program(&law, "xdg-config:app", XDG_NOTE);
    let config = law.path("t/c");
    let real = law.path("dotfiles/app");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, config.join("app")).unwrap();
    let (status, stderr) = xdg_run(&law, &program, &[("XDG_CONFIG_HOME", config.clone())], &[]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(std::fs::read(real.join("note")).unwrap(), b"noted");

    let other = law.path("t/o");
    let target = law.path("missing/app");
    std::fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(&target, other.join("app")).unwrap();
    let (status, stderr) = xdg_run(&law, &program, &[("XDG_CONFIG_HOME", other.clone())], &[]);
    assert_eq!(status, Some(103), "{stderr}");
    assert!(
        stderr.contains("not started: directory grant `"),
        "{stderr}"
    );
    assert!(!law.path("missing").exists(), "{stderr}");
}

#[test]
fn xdg_directory_is_not_created_by_a_describe_launch() {
    let law = PackageLaw::new();
    let program = xdg_program(&law, "xdg-config:app", XDG_NOTE);
    let config = law.path("t/c");
    let (_, stderr) = xdg_run(
        &law,
        &program,
        &[("XDG_CONFIG_HOME", config.clone())],
        &["--hirsel-describe", "--hirsel-n-place=1"],
    );
    assert!(!config.exists(), "{stderr}");
}
