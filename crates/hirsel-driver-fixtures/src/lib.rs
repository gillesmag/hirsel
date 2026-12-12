//! Shared inputs and command setup for driver laws.

use hirsel_core_ids::PackageId;
use hirsel_core_resolve::{CorpusManifest, ModuleSource, PackageManifest};
use std::process::Command;
use std::{
    marker::PhantomData,
    path::{Path, PathBuf},
};

pub mod recording;

type Reply = (Option<i32>, String, String);

fn archive(workspace: &Path, variable: &str) -> PathBuf {
    workspace.join(std::env::var_os(variable).unwrap_or_else(|| panic!("missing {variable}")))
}

pub fn record_runtime(workspace: &Path) -> PathBuf {
    archive(workspace, "HIRSEL_CORE_RT_RECORD_ARCHIVE")
        .canonicalize()
        .expect("recording runtime archive")
}

pub fn request_inputs(source: &str, dir: &Path) -> CorpusManifest {
    let source_file = dir.join("main.hirsel");
    std::fs::write(&source_file, source).unwrap();
    CorpusManifest {
        core: PackageId::v1("core"),
        packages: vec![PackageManifest {
            comptime: Default::default(),
            namespace: None,
            package: PackageId::v1("app"),
            sources: vec![ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file: source_file,
                modules: vec!["main".into()],
                signatures: false,
            }],
            dependencies: vec![],
            toolchain: false,
        }],
    }
}

pub fn native_source_inputs(source: &str, dir: &Path) -> CorpusManifest {
    let mut inputs = request_inputs(source, dir);
    let core = dir.join("core.hirsel");
    std::fs::write(&core, "pub type Result[T, E] = Ok(T) | Error(E)\npub type Exit: key { status: u8 }\npub opaque type Args\npub opaque type Stdout\npub opaque type Dir\npub opaque type Net\npub opaque type Clock\npub opaque type Random\npub opaque type Stderr\npub opaque type Stdin\npub opaque type Env\npub opaque type Process\npub opaque type Tasks\n").unwrap();
    inputs.packages[0].dependencies.push(PackageId::v1("core"));
    inputs.packages.push(PackageManifest {
        comptime: Default::default(),
        namespace: None,
        package: PackageId::v1("core"),
        sources: vec![hirsel_core_resolve::ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file: core,
            modules: vec!["core".into()],
            signatures: true,
        }],
        dependencies: vec![],
        toolchain: false,
    });
    inputs
}

pub trait PackageCommand {
    fn workspace() -> PathBuf;
    fn command(args: &[String], directory: &Path) -> Command;
    fn capture(command: Command) -> Reply;
}

pub struct PackageLaw<C> {
    pub dir: tempfile::TempDir,
    pub libraries: PathBuf,
    workspace: PathBuf,
    command: PhantomData<C>,
}

impl<C: PackageCommand> PackageLaw<C> {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let workspace = C::workspace().canonicalize().unwrap();
        let libraries = workspace.join("core").canonicalize().unwrap();
        std::fs::create_dir(dir.path().join("packages")).unwrap();
        std::fs::create_dir(dir.path().join("fixtures")).unwrap();
        Self {
            dir,
            libraries,
            workspace,
            command: PhantomData,
        }
    }

    pub fn output(command: Command) -> Reply {
        C::capture(command)
    }

    pub fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    pub fn manifest(&self, dir: &str, name: &str, version: &str, fields: &str) {
        self.write(
            &format!("{dir}/hirsel.hcfg"),
            format!(
                "pkg_v1.Package(name: {name:?}, version: {version:?}, min_hirsel: \"0.6.0\", charge: ChargeV1, {fields})\n"
            ),
        );
    }

    pub fn library(&self, dir: &str, name: &str, version: &str, source: &str, fields: &str) {
        let module = name.rsplit('/').next().unwrap();
        let fields = if fields.is_empty() {
            "dependencies: [],"
        } else {
            fields
        };
        self.manifest(
            dir,
            name,
            version,
            &format!("sources: [(\"{module}.hirsel\", {module:?})], {fields}"),
        );
        self.write(&format!("{dir}/{module}.hirsel"), source);
    }

    pub fn app(&self, dir: &str, fields: &str) {
        self.write(&format!("{dir}/main.hirsel"), PACKAGE_MAIN);
        let fields = if fields.is_empty() {
            "dependencies: [],"
        } else {
            fields
        };
        self.manifest(
            dir,
            "local/app",
            "1.0.0",
            &format!("sources: [(\"main.hirsel\", \"main\")], {fields}"),
        );
    }

    pub fn with_store(&self, arguments: &[&str], store: &str) -> Reply {
        Self::output(self.command(arguments, store))
    }

    /// The request child for `arguments` over package store `store`, not yet run.
    pub fn command(&self, arguments: &[&str], store: &str) -> Command {
        let args = self.request_args(arguments, store);
        let mut command = C::command(&args, self.dir.path());
        command.env("XDG_CACHE_HOME", self.path("cache"));
        command
    }

    pub fn request_args(&self, arguments: &[&str], store: &str) -> Vec<String> {
        let mut args = arguments
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>();
        args.extend([
            "--package-store".into(),
            self.path(store).to_str().unwrap().into(),
        ]);
        if matches!(arguments[0], "check" | "test" | "run" | "build" | "inspect") {
            if !arguments.contains(&"--recipe") && !arguments.contains(&"--libraries") {
                args.extend([
                    "--libraries".into(),
                    self.libraries.to_str().unwrap().into(),
                ]);
            }
        }
        if matches!(arguments[0], "build") {
            args.extend([
                "--code-store".into(),
                self.path("code-store").to_str().unwrap().into(),
            ]);
        }
        if matches!(arguments[0], "run" | "test" | "build") {
            let runtime = if arguments
                .iter()
                .any(|arg| matches!(*arg, "--laws" | "--debug"))
            {
                record_runtime(&self.workspace)
            } else {
                archive(&self.workspace, "HIRSEL_CORE_RT_ARCHIVE")
            };
            args.extend([
                "--runtime".into(),
                runtime.canonicalize().unwrap().to_str().unwrap().into(),
            ]);
        }
        args
    }

    pub fn run(&self, args: &[&str]) -> Reply {
        self.with_store(args, "packages")
    }

    /// A request with no package or build options, such as `hirsel coverage`.
    pub fn tool(&self, args: &[&str]) -> Reply {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        Self::output(C::command(&args, self.dir.path()))
    }

    pub fn pass(output: Reply) -> String {
        let (status, stdout, stderr) = output;
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        stdout
    }

    pub fn refuse(output: Reply, reason: &str) {
        let (status, stdout, stderr) = output;
        assert_eq!(status, Some(2), "{stdout}\n{stderr}");
        assert_eq!(stderr, format!("hirsel: {reason}\n"));
    }

    pub fn fixture(&self, directory: &str, out: &str) -> String {
        Self::pass(self.with_store(&["pack", directory, "--output", out], "fixtures"))
    }

    pub fn fixture_json(&self) {
        self.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
        self.library("jy", "fixture.test/json", "1.0.1", PACKAGE_Y_SOURCE, "");
        std::fs::create_dir_all(self.path("vendor")).unwrap();
        assert_eq!(
            self.fixture("jx", "vendor/jx.hpkg"),
            format!("fixture.test/json@1 1.0.0 {PACKAGE_X}\n")
        );
        assert_eq!(
            self.fixture("jy", "vendor/jy.hpkg"),
            format!("fixture.test/json@1 1.0.1 {PACKAGE_Y}\n")
        );
    }

    pub fn encoded(&self, root: &str) -> Vec<u8> {
        std::fs::read(self.path(&package_entry("fixtures", root))).unwrap()
    }

    pub fn empty_store(&self) {
        assert!(
            std::fs::read_dir(self.path("packages"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    pub fn property_example() -> Self {
        let law = Self::new();
        law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),");
        law.write("app/main.hirsel", PROP_LAW_PACKAGE);
        law
    }

    pub fn run_at(&self, dir: &str, args: &[&str]) -> Reply {
        let mut arguments = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        arguments.extend([
            "--package-store".into(),
            self.path("packages").to_str().unwrap().into(),
            "--libraries".into(),
            self.libraries.to_str().unwrap().into(),
        ]);
        let mut command = C::command(&arguments, &self.path(dir));
        command.env("XDG_CACHE_HOME", self.path("cache"));
        Self::output(command)
    }
}

pub const PACKAGE_X: &str =
    "sha256:65374024d8f6e9d7d7009854b26d9eb03b8373221eba96853dfbb6f5b8be3727";
pub const PACKAGE_Y: &str =
    "sha256:6883d4e3f5b28b9ce46d75394c31b911bf034ed4da3117d2a2a5de253c1a2ef9";
pub const PACKAGE_X_SOURCE: &str = "pub fn version() -> u64 { 1u64 }\n";
pub const PACKAGE_Y_SOURCE: &str = "pub fn version() -> u64 { 2u64 }\n";
pub const PACKAGE_MAIN: &str = "pub fn main() -> Result[(), Exit] { Ok(()) }\n";

pub fn package_entry(store: &str, root: &str) -> String {
    let hex = root.strip_prefix("sha256:").unwrap();
    format!("{store}/{}/{}", &hex[..2], &hex[2..])
}

pub const PROP_LAW_PACKAGE: &str = r#"
fn ok(x: u64) -> Result[(), String] { Ok(()) }
fn never(x: u64) -> bool { false }

@test
fn exhaustive() -> Result[(), ()] {
    let _ = std.prop.all(std.prop.config(), std.prop.u64_in(0, 9), ok)
    Ok(())
}

@test
fn catch_all() -> Result[(), ()] {
    let mut c = std.prop.config()
    c.cases = 5
    match std.prop.all(c, std.prop.u64_in(0, 9), ok) {
        _ => Ok(()),
    }
}

@test
fn discards() -> Result[(), ()] {
    match std.prop.all(std.prop.config(), std.prop.filter(std.prop.u64_in(0, 3), never), ok) {
        Held(_, _) => Ok(()),
        _ => Error(()),
    }
}

@test
fn falsified() -> Result[(), ()] {
    std.prop.check(std.prop.config(), std.prop.u64_in(0, 9), fn(x: u64) -> Result[(), String] {
        if x < 5 { Ok(()) } else { Error(string.from("x < 5")) }
    })
}
"#;

pub const PACKAGE_W: &str =
    "sha256:35f96cf9d1a2c255f014d268fe823e2df1f845362b459a46b7a6098e6e848fb3";
pub const PACKAGE_D: &str =
    "sha256:5dd92534be49de850329b90dd7a51182d9548988f89ad95ecb369b4332fe0cc9";

pub fn package_frame(entry: &[u8]) -> Vec<u8> {
    // RFC 8878: one single-segment frame with raw blocks.
    let size = u32::try_from(entry.len()).unwrap();
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd];
    if let Ok(small) = u8::try_from(size) {
        frame.extend([0x20, small]);
    } else if let Ok(medium) = u16::try_from(size - 256) {
        frame.push(0x60);
        frame.extend(medium.to_le_bytes());
    } else {
        frame.push(0xa0);
        frame.extend(size.to_le_bytes());
    }
    let mut remaining = entry;
    loop {
        let (block, tail) = remaining.split_at(remaining.len().min(128 << 10));
        let header = ((block.len() as u32) << 3) | u32::from(tail.is_empty());
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.extend_from_slice(block);
        if tail.is_empty() {
            break;
        }
        remaining = tail;
    }
    frame
}

pub fn package_bundle(entries: &[&[u8]]) -> Vec<u8> {
    let frames: Vec<_> = entries
        .iter()
        .map(|entry| {
            let root = hirsel_core_ids::ContentHash::of_parts("hirsel.library-root.v1", [*entry]);
            (root.0, package_frame(entry))
        })
        .collect();
    let rows: Vec<_> = frames
        .iter()
        .map(|(root, frame)| (*root, frame.as_slice()))
        .collect();
    package_frames(rows[0].0, &rows)
}

pub fn package_frames(head: [u8; 32], frames: &[([u8; 32], &[u8])]) -> Vec<u8> {
    fn varint(mut number: usize, output: &mut Vec<u8>) {
        while number >= 128 {
            output.push(((number % 128) | 128) as u8);
            number /= 128;
        }
        output.push(number as u8);
    }
    let mut frames = frames.to_vec();
    frames.sort_unstable_by_key(|(root, _)| *root);
    let mut bytes = b"HIRSCLOS\x01\x06".to_vec();
    bytes.extend_from_slice(&head);
    varint(frames.len(), &mut bytes);
    for (root, frame) in frames {
        bytes.push(6);
        bytes.extend_from_slice(&root);
        varint(frame.len(), &mut bytes);
        bytes.extend_from_slice(frame);
    }
    bytes
}

pub fn tape_run(
    program: &Path,
    argv: &[&str],
    record: Option<&Path>,
) -> (Option<i32>, String, String) {
    let mut cmd = std::process::Command::new(program);
    cmd.args(argv);
    if let Some(path) = record {
        cmd.env("HIRSEL_RECORD", path);
    } else {
        cmd.env_remove("HIRSEL_RECORD");
    }
    let output = cmd.output().unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

pub fn observed_tape_run(program: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let raw = tempfile::NamedTempFile::new().unwrap();
    let output = Command::new(program)
        .args(args)
        .env_remove("HIRSEL_RECORD")
        .env("HIRSEL_PROFILE", raw.path())
        .output()
        .unwrap();
    if output.status.success() {
        let data = std::fs::read(raw.path()).unwrap();
        assert!(
            data.starts_with(b"HIRSOBS3") && data.len() > 8,
            "{program:?}: runtime observations"
        );
    }
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

pub fn test_cc() -> PathBuf {
    PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/clang")
}

/// A C driver that appends `extra` to every command, as a wrapper does.
pub fn appending_driver(dir: &Path, name: &str, extra: &str) -> PathBuf {
    let quote = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let cc = dir.join(name);
    let script = format!("#!/bin/sh\nexec {} \"$@\" {extra}\n", quote(&test_cc()));
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(&cc, script).unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    cc
}

pub fn run_clean(binary: &Path, exit: i32) {
    let result = Command::new(binary).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(exit),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stdout.is_empty());
    assert!(result.stderr.is_empty());
}

pub fn assert_not_started(output: &std::process::Output, line: &str) {
    assert_eq!(output.status.code(), Some(103), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(output.stderr, line.as_bytes());
}

pub fn corpus_files(dir: &Path, tests: bool) -> Vec<hirsel_core_resolve::ModuleSource> {
    let mut paths = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(d) = pending.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                pending.push(p);
            } else if p.extension().is_some_and(|x| x == "hirsel") {
                paths.push(p);
            }
        }
    }
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(dir).unwrap().with_extension("");
            let modules: Vec<String> = rel.iter().map(|m| m.to_string_lossy().into()).collect();
            (tests || modules[0] != "tests").then_some(hirsel_core_resolve::ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file: p,
                modules,
                signatures: dir.ends_with("core"),
            })
        })
        .collect()
}

/// The suite program: core from `core`, std from `root`, langarena from
/// `langarena`, tests included.
/// `std@1` as the toolchain loads it: its modules come from the source inventory in
/// `core/std/hirsel.hcfg`, where several files can make up one module.
pub fn std_manifest(root: &Path) -> PackageManifest {
    let dir = root.join("core/std");
    let mapping = hirsel_config_schema::std_sources(&dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    PackageManifest::mapped(
        &dir,
        PackageId::v1("std"),
        mapping,
        false,
        vec![PackageId::v1("core")],
    )
}

pub fn langarena_inputs(root: &Path, core: &Path, langarena: &Path) -> CorpusManifest {
    CorpusManifest {
        core: PackageId::v1("core"),
        packages: vec![
            PackageManifest {
                comptime: Default::default(),
                namespace: None,
                package: PackageId::v1("core"),
                sources: corpus_files(core, false),
                dependencies: vec![],
                toolchain: false,
            },
            std_manifest(root),
            PackageManifest {
                comptime: Default::default(),
                namespace: None,
                package: PackageId::v1("langarena"),
                sources: corpus_files(langarena, true),
                dependencies: vec![PackageId::v1("core"), PackageId::v1("std")],
                toolchain: false,
            },
        ],
    }
}

pub fn pty() -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
    use std::os::fd::FromRawFd;
    let mut master = -1;
    let mut slave = -1;
    // SAFETY: the two result slots are distinct and live. Null selects
    // the default terminal settings and skips the device name.
    unsafe {
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            0,
            "{}",
            std::io::Error::last_os_error(),
        );
        (
            std::os::fd::OwnedFd::from_raw_fd(master),
            std::os::fd::OwnedFd::from_raw_fd(slave),
        )
    }
}

pub fn http_reply_bytes(
    connection: &mut std::io::BufReader<std::net::TcpStream>,
    status: &str,
    body: &[u8],
) -> Vec<u8> {
    use std::io::{BufRead, Read};

    let mut reply = String::new();
    connection.read_line(&mut reply).unwrap();
    assert_eq!(reply, status);
    let mut length = None;
    let mut date = None;
    loop {
        let mut line = String::new();
        assert_ne!(connection.read_line(&mut line).unwrap(), 0, "{reply}");
        reply.push_str(&line);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = Some(value.trim_end().parse::<usize>().unwrap());
        }
        if let Some(value) = line.strip_prefix("Date: ") {
            date = Some(value.trim_end().to_owned());
        }
    }
    assert_eq!(length, Some(body.len()), "{reply}");
    if status.starts_with("HTTP/1.1 200 ") {
        let date = date.expect("a successful response carries Date");
        assert_eq!(date.len(), 29, "{date}");
        assert!(date.ends_with(" GMT"), "{date}");
    }
    let mut got = vec![0; body.len()];
    connection.read_exact(&mut got).unwrap();
    assert_eq!(got, body);
    let mut bytes = reply.into_bytes();
    bytes.extend(got);
    bytes
}

pub fn host_triple() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => "x86_64-unknown-linux-gnu",
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu",
        ("aarch64", "macos") => "aarch64-apple-darwin",
        (arch, os) => panic!("unsupported native test host {arch}-{os}"),
    }
}
