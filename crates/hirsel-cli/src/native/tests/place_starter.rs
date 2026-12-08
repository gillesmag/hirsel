use super::{Dev, File, PUBLIC, PackageLaw, Path, fs};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::Command,
    time::{Duration, Instant, SystemTime},
};

const LINK: &str = "hirsel dev listen service=link address=";

pub(super) fn checked(command: &mut Command) {
    checked_beside(command, None);
}

/// Runs `command`; when it fails, also prints the output of the `hirsel dev`
/// it ran against, which says why the Place refused or closed.
fn checked_beside(command: &mut Command, dev: Option<&Dev>) {
    eprintln!("{command:?} started");
    let started = Instant::now();
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        dev.map_or_else(String::new, |dev| format!(
            "\n---- hirsel dev stdout ----\n{}\n---- hirsel dev stderr ----\n{}",
            fs::read_to_string(&dev.output).unwrap_or_default(),
            fs::read_to_string(&dev.error).unwrap_or_default(),
        )),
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
    let seed = install_path();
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

pub(super) fn install_path() -> std::path::PathBuf {
    input("HIRSEL_PLACE_TEST_INSTALL")
}

pub(super) fn input(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os(name).unwrap())
        .canonicalize()
        .unwrap()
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

fn websocket_upgrade(address: &str, host: &str, origin: &str) -> (String, BufReader<TcpStream>) {
    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        client,
        "GET /hirsel HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: hirsel.12\r\n\r\n"
    )
    .unwrap();
    let mut client = BufReader::new(client);
    let mut response = String::new();
    loop {
        let start = response.len();
        if client.read_line(&mut response).unwrap() == 0 || &response[start..] == "\r\n" {
            return (response, client);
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
    assert!(!law.path("app/group.hcfg").exists());
    let manifest = fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap();
    assert!(manifest.contains("deploy: Some(Deploy("));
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

pub(super) fn starter(law: &PackageLaw) -> impl Fn(&str) -> Command {
    starter_at(law, installed(law))
}

#[test]
fn starter_token_requires_owner_only_key_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let law = PackageLaw::new();
    let cli = starter_at(&law, install_path().join("hirsel"));
    let key = law.path("app/.dev-issuer.jwk");
    let token = || cli("dev").arg("token").output().unwrap();

    let initial = token();
    assert!(
        initial.status.success(),
        "{}",
        String::from_utf8_lossy(&initial.stderr)
    );
    assert_eq!(initial.stdout.split(|byte| *byte == b'.').count(), 3);
    for mode in [0o644, 0o640, 0o620, 0o610, 0o604, 0o602, 0o601] {
        fs::set_permissions(&key, fs::Permissions::from_mode(mode)).unwrap();
        let refused = token();
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(2), "{mode:o}: {stderr}");
        assert!(refused.stdout.is_empty(), "{mode:o}");
        assert!(
            stderr.contains(".dev-issuer.jwk") && stderr.contains("chmod 600"),
            "{stderr}"
        );
    }
    fs::set_permissions(&key, fs::Permissions::from_mode(0o400)).unwrap();
    let read_only = token();
    assert!(
        read_only.status.success(),
        "{}",
        String::from_utf8_lossy(&read_only.stderr)
    );
    assert_eq!(read_only.stdout.split(|byte| *byte == b'.').count(), 3);
}

fn starter_at(law: &PackageLaw, hirsel: std::path::PathBuf) -> impl Fn(&str) -> Command {
    let empty_path = law.path("empty-path");
    fs::create_dir(&empty_path).unwrap();
    fs::create_dir(law.path("run")).unwrap();
    let command = move |verb: &str| {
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
    checked(
        command("new")
            .args(["app", "--place"])
            .current_dir(law.dir.path()),
    );
    command
}

pub(super) fn start_dev(law: &PackageLaw, mut command: Command, link: bool) -> Dev {
    if link {
        command.arg("--link");
    }
    let starting = Instant::now();
    let mut dev = launch_dev(law, command);
    dev.wait_for(PUBLIC);
    if link {
        dev.wait_for(LINK);
    }
    eprintln!(
        "first dev serving took {:.3}s",
        starting.elapsed().as_secs_f64()
    );
    dev
}

fn launch_dev(law: &PackageLaw, mut command: Command) -> Dev {
    let output = law.path("dev.stdout");
    let error = law.path("dev.stderr");
    Dev {
        child: command
            .arg("--platform-host")
            .arg(platform_host())
            .stdout(File::create(&output).unwrap())
            .stderr(File::create(&error).unwrap())
            .spawn()
            .unwrap(),
        output,
        error,
    }
}

#[test]
fn packed_dev_keeps_the_selected_store_on_a_body_edit() {
    use std::os::unix::fs::MetadataExt;

    let law = PackageLaw::new();
    let cli = starter_at(&law, install_path().join("hirsel"));
    let selected = law.path("selected-store");
    let mut command = cli("dev");
    command
        .arg("--json")
        .arg("--backend")
        .arg("cranelift")
        .arg("--store")
        .arg(&selected);
    let mut dev = launch_dev(&law, command);
    dev.wait_for("\"service\":\"public\"");
    let lock = selected.join("LOCK");
    let inode = fs::metadata(&lock).unwrap().ino();
    let first = law.path("app/.hirsel-dev/gen/1/place");
    hirsel_mod::Module::parse(&fs::read(first).unwrap()).expect("dev served a packed Place");
    assert!(!law.path("app/LOCK").exists());
    let initial = serving_event(&dev);

    let source = law.path("app/main.hirsel");
    let text = fs::read_to_string(&source).unwrap();
    assert_eq!(text.matches("owner: \"local\"").count(), 1);
    fs::write(
        &source,
        text.replace("owner: \"local\"", "owner: \"edited\""),
    )
    .unwrap();
    dev.wait_for("serving generation 2, activation");
    checked(cli("dev").arg("wait").arg("--json"));

    let updated = serving_event(&dev);
    assert_eq!(initial["listen"], updated["listen"]);
    assert_eq!(initial["pid"], updated["pid"]);
    assert_ne!(initial["generation"], updated["generation"]);
    let desk = cli("store").args(["inspect", "dev"]).output().unwrap();
    assert!(
        desk.status.success(),
        "{}",
        String::from_utf8_lossy(&desk.stderr)
    );
    let catalog = String::from_utf8(desk.stdout).unwrap();
    assert!(
        catalog.lines().any(|line| line == "table notes: 0 rows"),
        "{catalog}"
    );
    assert_eq!(fs::metadata(lock).unwrap().ino(), inode);
    assert!(!law.path("app/LOCK").exists());
    dev.stop();
}

fn serving_event(dev: &Dev) -> Value {
    let events = fs::read_to_string(&dev.output).unwrap();
    let serving = events
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["payload"]["state"] == "Serving")
        .last()
        .expect("dev reported its serving executor");
    let payload = serving["payload"].clone();
    assert!(payload["pid"].as_u64().unwrap() > 0);
    payload
}

pub(super) fn address<'a>(output: &'a str, prefix: &str) -> &'a str {
    output
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .and_then(|rest| rest.split_once(' '))
        .unwrap()
        .0
}

#[test]
fn dev_serves_new_mapped_asset_after_edit() {
    let law = PackageLaw::new();
    let cli = starter(&law);
    let dev = start_dev(&law, cli("dev"), false);
    let output = fs::read_to_string(&dev.output).unwrap();
    let public = address(&output, PUBLIC);
    let status = |verb: &str, args: &[&str]| {
        let output = cli(verb).args(args).arg("--json").output().unwrap();
        assert!(output.status.success(), "{output:?}\n{}", dev.log());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let initial = status("status", &["--context", "dev", "--ready"]);
    let mut generation = initial["result"]["active"]["generation"].clone();
    assert!(generation.is_string(), "{initial}");

    let bytes = b"new file from this dev session\n\x00\xff";
    let replacement = b"replacement file\n\xff\x00";
    fs::write(law.path("app/web/dist/mapped.txt"), bytes).unwrap();
    fs::write(law.path("app/web/dist/replacement.txt"), replacement).unwrap();
    fs::write(law.path("app/web/dist/unmapped.txt"), b"private sibling\n").unwrap();

    let source = law.path("app/main.hirsel");
    let text = fs::read_to_string(&source).unwrap();
    let routes = "    let files =";
    assert_eq!(text.matches(routes).count(), 1);
    let request = |path: &str, code: &str, expected: Option<&[u8]>| {
        let mut client = TcpStream::connect(public).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            client,
            "GET {path} HTTP/1.1\r\nHost: {public}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let separator = response.windows(4).position(|bytes| bytes == b"\r\n\r\n");
        let (head, body) = response.split_at(separator.expect("HTTP response headers") + 4);
        let head = std::str::from_utf8(head).unwrap();
        assert!(
            head.starts_with(&format!("HTTP/1.1 {code} ")),
            "{path}: {head}"
        );
        if let Some(expected) = expected {
            assert_eq!(body, expected, "{path}");
        }
    };

    for (file, expected) in [
        (Some("mapped.txt"), Some(bytes.as_slice())),
        (Some("replacement.txt"), Some(replacement.as_slice())),
        (None, None),
    ] {
        let edited = match file {
            Some(file) => text.replace(
                routes,
                &format!(
                    concat!(
                        "    if path == b\"/mapped.txt\" {{\n",
                        "        return Some(assets.SiteAsset(name: \"{}\", content_type: \"text/plain\"))\n",
                        "    }}\n{}",
                    ),
                    file, routes,
                ),
            ),
            None => text.clone(),
        };
        let mut save = tempfile::NamedTempFile::new_in(law.path("app")).unwrap();
        save.write_all(edited.as_bytes()).unwrap();
        save.persist(&source).unwrap();

        // `dev wait` selects the saved source edit and returns its terminal receipt.
        let updated = status("dev", &["wait"]);
        assert_eq!(updated["result"]["state"], "Activated", "{updated}");
        assert!(updated["result"]["attempted"]["edit"].is_string());
        let next = &updated["result"]["active"]["generation"];
        assert!(next.is_string(), "{updated}");
        assert_ne!(*next, generation);
        generation = next.clone();

        request(
            "/mapped.txt",
            if expected.is_some() { "200" } else { "404" },
            expected,
        );
        request("/unmapped.txt", "404", None);
        request("/replacement.txt", "404", None);
    }
    dev.stop();
}

pub(super) fn fixture_command(fixture: &super::Fixture, verb: &str) -> Command {
    let mut command = Command::new(&fixture.compiler);
    command
        .args([
            verb,
            "runner",
            "--set",
            &format!("place.n_place={}", fixture.allowance),
            "--backend",
            "cranelift",
            "--source-core",
            "--source-std",
            "--runtime",
        ])
        .arg(&fixture.runtime)
        .arg("--libraries")
        .arg(fixture.law.path("libraries"))
        .current_dir(fixture.law.dir.path())
        .env("XDG_CACHE_HOME", fixture.law.path("cache"))
        // The seed's store key, which vouches for its code packs.
        .env("XDG_STATE_HOME", fixture.law.path("cache/state"));
    command
}

pub(super) fn keyed_place_wire(fixture: &super::Fixture) {
    // The active generation is a Place module. Run the fixture's seed action
    // through a standalone build of the same program and its declared grants.
    let seed = fixture.law.path("seed-place");
    checked(
        fixture_command(fixture, "build")
            .arg("--store")
            .arg(fixture.law.path("runner/.hirsel-dev/compiler"))
            .arg("--output")
            .arg(&seed),
    );
    checked(
        Command::new(&seed)
            .arg("seed-fixture")
            .current_dir(fixture.store()),
    );
    let mut dev = fixture.dev("keyed", &[]);
    dev.wait_for(PUBLIC);
    let image = fixture.executable(&fixture.state()[2]["active"]);
    let stdout = fs::read_to_string(&dev.output).unwrap();
    let public = address(&stdout, PUBLIC);
    // The session serving `image` answers its Describe; a generation it does not
    // serve is refused rather than described from the session's release.
    let sdk = |image: &Path| {
        let mut command = Command::new(&fixture.compiler);
        command
            .args(["sdk", "ts"])
            .arg(image)
            .args([
                "--set",
                &format!("place.n_place={}", super::ALLOWANCE),
                "--set",
                "build.place_timeout_ms=30000",
                "--output",
            ])
            .arg(fixture.law.path("sdk/runner"))
            .current_dir(fixture.law.dir.path())
            .env("XDG_RUNTIME_DIR", fixture.law.path("run"));
        command
    };
    let stale = fixture.law.path("runner/.hirsel-dev/gen/stale/place");
    let mut bytes = fs::read(&image).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fixture
        .law
        .write("runner/.hirsel-dev/gen/stale/place", bytes);
    let refused = sdk(&stale).output().unwrap();
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && why.contains("DevSessionStale"),
        "{why}"
    );
    fs::remove_dir_all(stale.parent().unwrap()).unwrap();
    checked(&mut sdk(&image));
    fixture.law.write(
        "dev_keyed.mjs",
        include_str!("../../testdata/dev_keyed.mjs"),
    );
    let node = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_NODE").unwrap())
        .canonicalize()
        .unwrap();
    checked(
        Command::new(node)
            .args(["--test", "--test-timeout=30000", "dev_keyed.mjs"])
            .env("HIRSEL_PLACE_URL", format!("http://{public}"))
            .current_dir(fixture.law.dir.path()),
    );
    assert!(!dev.stop().contains("installed activation"));
}

#[test]
fn generated_place_serves_authenticated_rows() {
    let law = PackageLaw::new();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let command = starter(&law);
    assert!(!law.path("app/web/dist/sdk").exists());

    // Let the UI observe a real credential expiry within the test's wait.
    let policy = law.path("app/auth.hirsel");
    let source = fs::read_to_string(&policy).unwrap();
    let lifetime = "    issuer.max_life_s = LOCAL_CREDENTIAL_MAX_LIFE_S";
    assert_eq!(source.matches(lifetime).count(), 1);
    let source = source.replace(lifetime, &format!("{lifetime}\n    issuer.leeway_s = 0u64"));
    fs::write(&policy, &source).unwrap();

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
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let fixed_address = occupied.local_addr().unwrap();
    let port = fixed_address.port().to_string();
    let busy = command("dev").args(["--port", &port]).output().unwrap();
    assert_eq!(busy.status.code(), Some(2), "{busy:?}");
    let why = String::from_utf8_lossy(&busy.stderr);
    assert!(
        why.contains(&fixed_address.to_string()) && why.contains("in use"),
        "{why}"
    );
    drop(occupied);
    let mut fixed = command("dev");
    fixed.args(["--port", &port]);
    let mut dev = start_dev(&law, fixed, true);
    dev.wait_for("Sign in http://127.0.0.1:");
    let output = fs::read_to_string(&dev.output).unwrap();
    let public = address(&output, PUBLIC);
    let origin = format!("http://{public}");
    assert_eq!(
        public.parse::<std::net::SocketAddr>().unwrap().ip(),
        std::net::Ipv4Addr::LOCALHOST,
    );
    assert_eq!(public, fixed_address.to_string());
    let browser_url = format!("Open {origin}/");
    assert!(output.lines().any(|line| line == browser_url));
    let switching = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSec-WebSocket-Protocol: hirsel.12\r\n\r\n";
    assert_eq!(
        websocket_upgrade(public, "127.0.0.1:8097", &origin).0,
        switching
    );
    assert_eq!(
        websocket_upgrade(public, "127.0.0.1:8097", "http://foreign.invalid").0,
        "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    assert_eq!(
        websocket_upgrade(public, "127.0.0.1", "http://127.0.0.1").0,
        "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    let wrong_port = format!("http://127.0.0.1:{}", fixed_address.port() ^ 1);
    assert!(
        websocket_upgrade(public, public, &wrong_port)
            .0
            .starts_with("HTTP/1.1 403")
    );
    let link = address(&output, LINK);
    law.write(
        "app/exercise.mjs",
        include_str!("../../testdata/place_starter.mjs"),
    );
    let exercise = |dev: &Dev, origin: &str| {
        let mut test = Command::new(&node);
        test.args([
            "--experimental-vm-modules",
            "--test",
            "--test-timeout=300000",
        ])
        .arg("exercise.mjs")
        .env("PATH", law.path("empty-path"))
        .env("TMPDIR", law.dir.path())
        .env("HIRSEL_PLACE_URL", origin)
        .env("HIRSEL_DEV_STDOUT", &dev.output)
        .env("HIRSEL_BIN", command("dev").get_program())
        .env("XDG_RUNTIME_DIR", law.path("run"))
        .current_dir(law.path("app"));
        test
    };
    checked_beside(
        exercise(&dev, &origin).env("HIRSEL_PLACE_LINK_URL", format!("http://{link}")),
        Some(&dev),
    );
    dev.stop();

    let strict = "caller.subject == b\"local\"";
    assert!(source.contains(strict));
    fs::write(
        &policy,
        source.replace(
            strict,
            "(caller.subject == b\"local\" || caller.subject == b\"second-user\")",
        ),
    )
    .unwrap();
    let mut fresh = command("dev");
    fresh.arg("--fresh");
    let mut admitting = start_dev(&law, fresh, false);
    admitting.wait_for("Sign in http://127.0.0.1:");
    let output = fs::read_to_string(&admitting.output).unwrap();
    let origin = format!("http://{}", address(&output, PUBLIC));
    checked_beside(
        exercise(&admitting, &origin).env("HIRSEL_PLACE_TEST_ADMITTED_SUBJECT", "1"),
        Some(&admitting),
    );
    admitting.stop();
}

#[test]
fn old_sdk_places_entries_after_contract_update() {
    let law = PackageLaw::new();
    let command = starter(&law);
    let source = law.path("app/main.hirsel");
    let starter = fs::read_to_string(&source).unwrap();
    let registration = "    runner.site_http(mut entries, respond_site)";
    assert_eq!(starter.matches(registration).count(), 1);
    let common = starter.replace(
        registration,
        concat!(
            "    runner.site_http(mut entries, respond_site)\n",
            "    runner.compute(mut entries, code.describe(compat_argument), 65536u64, runner.DEFAULT_STEPS)?\n",
            "    runner.compute(mut entries, code.describe(compat_result), 65536u64, runner.DEFAULT_STEPS)?\n",
            "    runner.compute(mut entries, code.describe(compat_sibling), 65536u64, runner.DEFAULT_STEPS)?"
        ),
    ) + "\nfn compat_sibling(take value: u32) -> Result[u32, Capacity] {\n    Ok(value + 1u32)\n}\n";
    fs::write(
        &source,
        format!(
            "{common}{}",
            include_str!("../../testdata/old_sdk_contract_v1.hirsel")
        ),
    )
    .unwrap();
    let mut dev_command = command("dev");
    dev_command.args(["--backend", "cranelift"]);
    let mut dev = start_dev(&law, dev_command, false);
    dev.wait_for("Sign in http://127.0.0.1:");

    // Keep the entire old SDK, including its generated codecs and Wants.
    checked(
        Command::new("cp")
            .arg("-R")
            .args([law.path("app/web/dist/sdk"), law.path("old-sdk")]),
    );
    law.write(
        "old_sdk_contract.mjs",
        include_str!("../../testdata/old_sdk_contract.mjs"),
    );
    let dev_output = dev.output.clone();
    let run_client = |phase: &str| {
        checked(
            Command::new(input("HIRSEL_PLACE_TEST_NODE"))
                .args(["--test", "--test-timeout=30000", "old_sdk_contract.mjs"])
                .env("HIRSEL_DEV_STDOUT", &dev_output)
                .env("HIRSEL_CONTRACT_PHASE", phase)
                .current_dir(law.dir.path()),
        );
    };
    run_client("before");

    fs::write(
        &source,
        format!(
            "{common}{}",
            include_str!("../../testdata/old_sdk_contract_v2.hirsel")
        ),
    )
    .unwrap();
    dev.wait_for("serving generation 2, activation");
    checked(command("dev").args(["wait", "--json"]));
    run_client("after");
    dev.stop();
}

#[test]
fn public_proxy_recovers_a_slot_after_refusal() {
    let law = PackageLaw::new();
    let command = starter(&law);
    let dev = start_dev(&law, command("dev"), false);
    let output = fs::read_to_string(&dev.output).unwrap();
    let public = address(&output, PUBLIC);
    let origin = format!("http://{public}");
    let (response, mut idle) = websocket_upgrade(public, public, &origin);
    assert!(response.starts_with("HTTP/1.1 101 "), "{response}");

    let connect = || {
        let stream = TcpStream::connect(public).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
    };
    // The upgraded WebSocket already holds one of the 64 slots.
    let mut held = (1..64).map(|_| connect()).collect::<Vec<_>>();
    // A connection past the limit is answered 503 and closed (V-21).
    for refusal in 0..2 {
        let mut answer = String::new();
        connect().read_to_string(&mut answer).unwrap();
        assert!(
            answer.starts_with("HTTP/1.1 503 "),
            "refusal {refusal} found a free slot: {answer}"
        );
    }

    drop(held.pop().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    let admitted = loop {
        let mut stream = connect();
        let mut response = String::new();
        let request = format!("GET / HTTP/1.1\r\nHost: {public}\r\nConnection: close\r\n\r\n");
        let answer = stream
            .write_all(request.as_bytes())
            .and_then(|_| BufReader::new(&mut stream).read_line(&mut response));
        if response.starts_with("HTTP/1.1 200 ") {
            break stream;
        }
        assert!(
            Instant::now() < deadline,
            "closed worker did not free its slot: {answer:?} {response}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(admitted);
    dev.stop();
    assert_eq!(
        idle.read(&mut [0]).unwrap(),
        0,
        "idle WebSocket closed at stop"
    );
}

#[test]
fn public_relay_serves_sequential_writes() {
    const WRITES: u32 = 200;
    let law = PackageLaw::new();
    let command = starter(&law);
    let dev = start_dev(&law, command("dev"), false);
    let output = fs::read_to_string(&dev.output).unwrap();
    let public = address(&output, PUBLIC);
    let token = command("dev").arg("token").output().unwrap();
    assert!(
        token.status.success(),
        "{}",
        String::from_utf8_lossy(&token.stderr)
    );
    let token = hirsel_core_ids::hex::encode(
        std::str::from_utf8(&token.stdout)
            .unwrap()
            .trim()
            .as_bytes(),
    );
    let mut input = File::create(law.path("app/writes.jsonl")).unwrap();
    for n in 0..WRITES {
        writeln!(
            input,
            "{}",
            json!({"id": n % 128 + 1, "text": format!("edit {n}")})
        )
        .unwrap();
    }
    drop(input);
    let birth = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let stream = format!("{birth:016x}0000000000000001");
    let mut writes = command("call");
    writes
        .args([
            "--url",
            &format!("ws://{public}/hirsel"),
            "--credential-env",
            "HIRSEL_TEST_PLACE_CREDENTIAL",
            "--stream",
            &stream,
            "--each",
            "writes.jsonl",
            "--",
            "main/write_note",
        ])
        .env("HIRSEL_TEST_PLACE_CREDENTIAL", token);
    let started = Instant::now();
    let result = writes.output().unwrap();
    let elapsed = started.elapsed();
    let stdout = std::str::from_utf8(&result.stdout).unwrap();
    assert!(
        result.status.success(),
        "{stdout}\n{}\n{}",
        String::from_utf8_lossy(&result.stderr),
        dev.log()
    );
    let receipts: Vec<_> = stdout.lines().collect();
    assert_eq!(receipts.len(), WRITES as usize);
    let mut previous_version = 0;
    for (n, line) in (0..WRITES).zip(receipts) {
        let receipt: Value =
            serde_json::from_str(line.strip_prefix(&format!("line {}: ", n + 1)).unwrap()).unwrap();
        assert_eq!(receipt["tag"], "Returned");
        assert_eq!(receipt["value"], json!({"tag":"Ok", "value":n % 128 + 1}));
        let version = receipt["deliveryVersion"].as_u64().unwrap();
        assert!(version > previous_version, "{receipt}");
        previous_version = version;
    }

    let (response, mut idle) = websocket_upgrade(public, public, &format!("http://{public}"));
    assert!(response.starts_with("HTTP/1.1 101 "), "{response}");
    dev.stop();
    assert_eq!(
        idle.read(&mut [0]).unwrap(),
        0,
        "idle session closes on stop"
    );
    let rate = f64::from(WRITES) / elapsed.as_secs_f64();
    eprintln!("public relay: {rate:.0} writes/s, {WRITES} authenticated writes in {elapsed:?}");
}
