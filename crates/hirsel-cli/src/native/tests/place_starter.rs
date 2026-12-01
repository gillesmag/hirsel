use super::{Dev, File, PackageLaw, Path, fs};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    process::Command,
    time::{Duration, Instant},
};

fn checked(command: &mut Command) {
    eprintln!("{command:?} started");
    let started = Instant::now();
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("{command:?} took {:.3}s", started.elapsed().as_secs_f64());
    eprint!("{}", String::from_utf8_lossy(&output.stdout));
}

/// The law's copy of the installation the build makes once per compiler
/// (`//:place-test-install`; on the Mac runner, `tools/ci/mac_native.py`): the
/// compiler, its std product and the starter's packages. A cold std install
/// takes minutes, so no law repeats it; each copies the relocatable
/// installation, which its requests may write.
fn installed(law: &PackageLaw) -> std::path::PathBuf {
    let seed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let copy = match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => {
            "cp -R --reflink=auto \"$1\"/. \"$2\" && chmod -R u+w \"$2\""
        }
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => "cp -cR \"$1\"/. \"$2\"",
    };
    let prefix = law.path("install");
    checked(
        Command::new("/bin/sh")
            .args(["-c", &format!("mkdir -p \"$2\" && {copy}"), "install"])
            .arg(seed)
            .arg(&prefix),
    );
    prefix.join("hirsel")
}

/// The platform host that `hirsel dev` starts as its ingress.
pub(super) fn platform_host() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_HOST").unwrap())
        .join("platform_main")
        .canonicalize()
        .unwrap()
}

fn websocket_upgrade(address: &str, host: &str, origin: &str) -> String {
    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        client,
        "GET /hirsel HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: hirsel.8\r\n\r\n"
    )
    .unwrap();
    let mut client = BufReader::new(client);
    let mut response = String::new();
    loop {
        let start = response.len();
        if client.read_line(&mut response).unwrap() == 0 || &response[start..] == "\r\n" {
            return response;
        }
    }
}

#[test]
fn nested_exec_dies_with_its_caller() {
    let law = PackageLaw::new();
    let hirsel = installed(&law);
    law.write("nested.py", include_str!("../../testdata/nested_exec.py"));
    checked(
        Command::new("python3")
            .arg(law.path("nested.py"))
            .arg(hirsel)
            .current_dir(law.dir.path()),
    );
}

#[test]
fn dev_compiles_guest_after_dependency_edit() {
    let law = PackageLaw::new();
    let hirsel = installed(&law);
    law.write("dev_guest.py", include_str!("../../testdata/dev_guest.py"));
    checked(
        Command::new("python3")
            .arg(law.path("dev_guest.py"))
            .arg(hirsel)
            .arg(platform_host())
            .current_dir(law.dir.path()),
    );
}

#[test]
fn workspace_serves_edits_and_restarts() {
    let law = PackageLaw::new();
    let hirsel = installed(&law);
    law.write(
        "workspace.py",
        include_str!("../../testdata/dev_workspace.py"),
    );
    checked(
        Command::new("python3")
            .arg(law.path("workspace.py"))
            .arg(hirsel)
            .arg(platform_host()),
    );
}

#[test]
fn generated_place_builds_a_checked_serving_factory() {
    let law = PackageLaw::new();
    let driver = installed(&law);
    let run = |args: &[&str]| {
        checked(
            Command::new(&driver)
                .args(args)
                .current_dir(law.dir.path())
                .env("XDG_CACHE_HOME", law.path("cache")),
        );
    };
    run(&["new", "app", "--place"]);
    run(&[
        "build",
        "app",
        "--locked",
        "--backend",
        "cranelift",
        "--emit",
        "module",
        "-o",
        "app.mod",
    ]);
    let bytes = fs::read(law.path("app.mod")).unwrap();
    let image = hirsel_mod::Module::parse(&bytes).unwrap();
    let registration = image.registration().unwrap().expect("starter registration");
    let factory = image.serving_factory().unwrap().expect("starter factory");
    for (descriptor, expected) in [(registration, "register"), (factory, "serve")] {
        let selected =
            hirsel_core_ids::module_build::ExportSelection::from_descriptor(descriptor.identity)
                .unwrap();
        assert_eq!(selected.definition.0.name, expected);
        assert!(descriptor.revision.is_some());
    }
    assert!(image.binding_table().unwrap().unwrap().schema.is_some());
}

#[test]
fn generated_place_serves_authenticated_rows() {
    let law = PackageLaw::new();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let hirsel = installed(&law);
    let empty_path = law.path("empty-path");
    fs::create_dir(&empty_path).unwrap();
    let command = |verb: &str| {
        let mut child = Command::new(&hirsel);
        child
            .arg(verb)
            .env("PATH", &empty_path)
            .env("TMPDIR", law.dir.path())
            .current_dir(law.path("app"))
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", law.path("run"));
        child
    };
    fs::create_dir(law.path("run")).unwrap();
    checked(
        command("new")
            .args(["app", "--place"])
            .current_dir(law.dir.path()),
    );
    checked(command("check").arg("--locked"));
    checked(command("test").args(["--test-timeout", "300"]));
    checked(command("sdk").args(["ts", ".", "--output", "web/sdk/main"]));
    // Dev uses its own compiler store. Release the build scratch before starting it.
    fs::remove_dir_all(law.path("app/.hirsel-core")).unwrap();

    let node = workspace
        .join(std::env::var_os("HIRSEL_PLACE_TEST_NODE").unwrap())
        .canonicalize()
        .unwrap();
    for file in [
        "package.json",
        "tsconfig.json",
        "web-sdk.mjs",
        ".bindings",
        "node_modules",
    ] {
        assert!(!law.path(&format!("app/{file}")).exists());
    }
    let output = law.path("dev.stdout");
    let error = law.path("dev.stderr");
    let starting = Instant::now();
    let mut dev = Dev {
        child: command("dev")
            .arg("--platform-host")
            .arg(platform_host())
            .args([
                "--link",
                "--",
                "--origin",
                "{origin}",
                "--origin",
                "http://127.0.0.1",
            ])
            .stdout(File::create(&output).unwrap())
            .stderr(File::create(&error).unwrap())
            .spawn()
            .unwrap(),
        output,
        error,
    };
    let prefix = "hirsel dev listen service=public address=";
    let link_prefix = "hirsel dev listen service=link address=";
    dev.wait_for(prefix);
    dev.wait_for(link_prefix);
    eprintln!(
        "first dev serving took {:.3}s",
        starting.elapsed().as_secs_f64()
    );
    let output = fs::read_to_string(&dev.output).unwrap();
    let printed = |prefix: &str| {
        output
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|rest| rest.split_once(' '))
            .unwrap()
            .0
    };
    let address = printed(prefix);
    let origin = format!("http://{address}");
    let switching = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSec-WebSocket-Protocol: hirsel.8\r\n\r\n";
    assert_eq!(
        websocket_upgrade(address, "127.0.0.1:8097", &origin),
        switching
    );
    assert_eq!(
        websocket_upgrade(address, "127.0.0.1:8097", "http://foreign.invalid"),
        "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    assert_eq!(
        websocket_upgrade(address, "127.0.0.1", "http://127.0.0.1"),
        switching
    );
    let link = printed(link_prefix);
    law.write(
        "app/exercise.mjs",
        include_str!("../../testdata/place_starter.mjs"),
    );
    checked(
        Command::new(node)
            .args([
                "--experimental-vm-modules",
                "--test",
                "--test-timeout=300000",
            ])
            .arg("exercise.mjs")
            .env("PATH", &empty_path)
            .env("TMPDIR", law.dir.path())
            .env("HIRSEL_PLACE_URL", format!("http://{address}"))
            .env("HIRSEL_PLACE_LINK_URL", format!("http://{link}"))
            .env("HIRSEL_BIN", &hirsel)
            .env("XDG_RUNTIME_DIR", law.path("run"))
            .current_dir(law.path("app")),
    );
    dev.stop();
}
