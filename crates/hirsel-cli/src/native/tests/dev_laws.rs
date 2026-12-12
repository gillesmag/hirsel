use super::PackageLaw;
use crate::launcher::store_open::StoreId;
#[cfg(hirsel_fault_laws)]
use hirsel_test_platform::fault::{Action, CONTROLLER_FLAG, Controller, InstallScope, Plan, Point};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::TcpStream,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};

#[path = "dev_calls_law.rs"]
mod calls_law;
#[path = "dev_checkpoint_law.rs"]
mod checkpoint_law;
#[path = "dev_commit_law.rs"]
mod commit_law;
#[path = "dev_diff_law.rs"]
mod diff_law;
#[path = "dev_eval_law.rs"]
mod eval_law;
#[path = "dev_loopback_law.rs"]
mod loopback_law;
#[path = "place_starter.rs"]
mod place_starter;
#[path = "dev_receipt_law.rs"]
mod receipt_law;
#[path = "dev_zero_drop.rs"]
mod zero_drop;

const ALLOWANCE: u64 = 8 << 20;
/// The stdout line that names the session's public listener.
const PUBLIC: &str = "hirsel dev listen service=public address=";
const FIXTURE: &str = include_str!("../../testdata/dev_place.hirsel");

struct Fixture {
    law: PackageLaw,
    compiler: PathBuf,
    runtime: PathBuf,
    external_store: Option<PathBuf>,
    allowance: String,
    trace_commit: bool,
    dev_args: &'static [&'static str],
}

impl Fixture {
    /// A loopback UDP bind grant selects the dedicated executor for install laws.
    fn dedicated() -> Self {
        Self::new().with_dedicated_grant()
    }

    fn with_dedicated_grant(self) -> Self {
        Self {
            dev_args: &[
                "--grant",
                "Net=Listen 127.0.0.1/32 0-65535;UdpBind 127.0.0.1/32 32000-32000",
            ],
            ..self
        }
    }

    fn new() -> Self {
        Self::from_artifacts("HIRSEL_PLACE_TEST_INSTALL", "HIRSEL_DEV_TEST_CACHE", None)
    }

    #[cfg(hirsel_fault_laws)]
    fn fault_law() -> Self {
        Self::from_artifacts(
            "HIRSEL_PLACE_FAULT_INSTALL",
            "HIRSEL_DEV_FAULT_CACHE",
            Some("HIRSEL_DEV_FAULT_RUNTIME"),
        )
        .with_dedicated_grant()
    }

    fn from_artifacts(install: &str, cache: &str, runtime: Option<&str>) -> Self {
        let law = PackageLaw::new();
        let options = super::native_options(
            hirsel_compiler_id::IDENTITY,
            super::Backend::Cranelift,
            law.dir.path(),
        );
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testdata");
        // Match the workspace seeded by //:dev-fixture-cache.
        place_starter::checked(
            Command::new("/bin/sh")
                .arg(testdata.join("dev_fixture.sh"))
                .arg(&law.libraries)
                .arg(&testdata)
                .arg(law.dir.path()),
        );
        let seed = place_starter::input(cache);
        let copy = match hirsel_core_driver::host::HOST_TARGET.os() {
            hirsel_core_layout::Os::Linux => {
                "cp -R --reflink=auto \"$1\"/. \"$2\" && chmod -R u+w \"$2\""
            }
            // The native CI seeder creates its cache as the same user.
            hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => "cp -cR \"$1\"/. \"$2\"",
        };
        let seeded = Command::new("/bin/sh")
            .args([
                "-c",
                &format!("mkdir -p \"$2\" && {copy} && chmod 700 \"$2/compiler\""),
                "seed",
            ])
            .arg(&seed)
            .arg(law.path("cache"))
            .output()
            .unwrap();
        assert!(
            seeded.status.success(),
            "{}",
            String::from_utf8_lossy(&seeded.stderr)
        );
        let dev = crate::launcher::private_dir(law.path("runner/.hirsel-dev")).unwrap();
        fs::rename(law.path("cache/compiler"), dev.join("compiler")).unwrap();
        fs::create_dir(law.path("run")).unwrap();
        let fixture = Self {
            law,
            compiler: place_starter::input(install).join("hirsel"),
            runtime: runtime.map_or_else(
                || options.runtime.canonicalize().unwrap(),
                place_starter::input,
            ),
            allowance: ALLOWANCE.to_string(),
            external_store: None,
            trace_commit: false,
            dev_args: &[],
        };
        fixture.release(0);
        fixture
    }

    fn release(&self, revision: u64) {
        self.law.write(
            "runner/dev_place.hirsel",
            FIXTURE.replace(
                "DEV_FIXTURE_RELEASE: u64 = 0u64",
                &format!("DEV_FIXTURE_RELEASE: u64 = {revision}u64"),
            ),
        );
    }

    fn dev(&self, label: &str, args: &[&str]) -> Dev {
        self.launch(
            label,
            args,
            #[cfg(hirsel_fault_laws)]
            None,
        )
    }

    #[cfg(hirsel_fault_laws)]
    fn fault(&self, label: &str, point: Point, action: Action) -> Dev {
        use std::sync::atomic::{AtomicU64, Ordering};
        static INVOCATION: AtomicU64 = AtomicU64::new(1);
        self.launch(
            label,
            &[],
            Some(Plan {
                invocation: INVOCATION.fetch_add(1, Ordering::Relaxed),
                point,
                action,
                occurrence: 1,
            }),
        )
    }

    fn launch(
        &self,
        label: &str,
        args: &[&str],
        #[cfg(hirsel_fault_laws)] fault: Option<Plan>,
    ) -> Dev {
        let output = self.law.path(&format!("{label}.stdout"));
        let error = self.law.path(&format!("{label}.stderr"));
        let command = |prefix: &[&str]| {
            let mut command = place_starter::fixture_command_with_prefix(self, "dev", prefix);
            if let Some(store) = &self.external_store {
                command.arg("--store").arg(store);
            }
            command
                .arg("--platform-host")
                .arg(place_starter::platform_host())
                .args(self.dev_args)
                .args(args)
                .env("XDG_RUNTIME_DIR", self.law.path("run"))
                .stdout(File::create(&output).unwrap())
                .stderr(File::create(&error).unwrap());
            if self.trace_commit {
                command.env("HIRSEL_TRACE_BUILD_COMMIT", "1");
            }
            command
        };
        #[cfg(hirsel_fault_laws)]
        if let Some(plan) = fault {
            let (controller, child) = Controller::spawn(plan, Duration::from_secs(300), |fd| {
                command(&[CONTROLLER_FLAG, &fd.to_string()])
            })
            .unwrap();
            return Dev {
                child,
                output,
                error,
                controller: Some(controller),
            };
        }
        Dev {
            child: command(&[]).spawn().unwrap(),
            output,
            error,
            #[cfg(hirsel_fault_laws)]
            controller: None,
        }
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.law.path("runner/.hirsel-dev/state.json")).unwrap())
            .unwrap()
    }

    fn executable(&self, reference: &Value) -> PathBuf {
        let generation = reference["number"].as_u64().unwrap();
        self.law
            .path(&format!("runner/.hirsel-dev/gen/{generation}/place"))
    }

    #[cfg(hirsel_fault_laws)]
    fn check_install_image(&self, cut: InstallScope, reference: &Value) {
        use hirsel_core_ids::sha256::Sha256Writer;
        let mut digest = Sha256Writer::default();
        std::io::copy(
            &mut File::open(self.executable(reference)).unwrap(),
            &mut digest,
        )
        .unwrap();
        assert_eq!(cut.image, digest.finish());
        assert_ne!(cut.attempt, 0);
    }

    fn store(&self) -> PathBuf {
        self.external_store
            .clone()
            .unwrap_or_else(|| self.law.path("runner/.hirsel-dev/stores/1"))
    }

    #[cfg(hirsel_fault_laws)]
    fn wait_unlocked(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let lock = File::open(self.store()).unwrap();
        loop {
            // SAFETY: the descriptor belongs to the fixture and is held only for this check.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "parent death did not release the Store supervisor lock"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn probe(&self, dev: &Dev, version: u64, value: u64) -> StoreId {
        let address = diff_law::dev_public_address(dev);
        let mut socket = TcpStream::connect(&address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            socket,
            "GET /hirsel/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        let status: Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(status["phase"], "ready");
        assert_eq!(status["n_place"], ALLOWANCE);
        assert!(dev.log().contains(&format!("activation {version},")));
        let read = diff_law::dev_call_entry(self, &address, "runner/dev_fixture_read", &[]);
        assert_eq!(read["value"].as_u64(), Some(value));
        loopback_law::store_id(&self.store())
    }

    fn vectors(&self) {
        // The workspace's library root, as `hirsel dev` gets it: its Store is the
        // toolchain's, so Store's private witness sampling resolves.
        let libraries = self.law.path("libraries");
        let definition = "runner@1/runner/dev_identity_vectors";
        let row = PackageLaw::pass(self.law.run(&[
            "test",
            "runner",
            "--libraries",
            libraries.to_str().unwrap(),
            "--source-core",
            "--source-std",
            "--backend",
            "cranelift",
            "--exact",
            definition,
            "--json",
            "--rerun",
        ]));
        let report = serde_json::from_str::<Value>(&row).unwrap()["result"].take();
        let vectors = report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["definition"] == definition)
            .and_then(|row| row["stdout"].as_str())
            .expect("the selected identity law must execute and emit its vectors");
        let digests: Vec<_> = vectors
            .lines()
            .map(|line| {
                let (description, expected) = line.split_once(' ').unwrap();
                let raw = hirsel_core_ids::hex::decode(description).unwrap();
                let (_, digest) = hirsel_sdk::Describe::read_with_identity(&raw).unwrap();
                assert_eq!(hirsel_core_ids::hex::encode(&digest), expected);
                digest
            })
            .collect();
        assert_eq!(digests.len(), 5);
        for digest in &digests[1..4] {
            assert_ne!(*digest, digests[0]);
        }
        assert_eq!(digests[0], digests[4]);
    }
}

struct Dev {
    child: Child,
    output: PathBuf,
    error: PathBuf,
    #[cfg(hirsel_fault_laws)]
    controller: Option<Controller>,
}

impl Dev {
    fn log(&self) -> String {
        fs::read_to_string(&self.error).unwrap()
    }

    fn wait_for(&mut self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if self.log().contains(needle)
                || fs::read_to_string(&self.output).unwrap().contains(needle)
            {
                return;
            }
            assert!(
                self.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "waiting for {needle:?}\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn children(&self) -> Vec<libc::pid_t> {
        let mut children = hirsel_host_tools::child_pids(self.child.id() as libc::pid_t).unwrap();
        children.sort_unstable();
        assert!(!children.is_empty());
        children
    }

    #[cfg(hirsel_fault_laws)]
    fn receipt(&self) -> Option<InstallScope> {
        self.controller
            .as_ref()
            .unwrap()
            .receipt()
            .unwrap_or_else(|error| {
                panic!("waiting for fault receipt: {error}\n{}", self.log());
            })
    }

    #[cfg(hirsel_fault_laws)]
    fn interrupt_at(mut self) -> Option<InstallScope> {
        let receipt = self.receipt();
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        receipt
    }

    fn stop(mut self) -> String {
        // SAFETY: the unreaped subprocess is owned by this test.
        assert_eq!(
            unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) },
            0
        );
        assert!(self.child.wait().unwrap().success(), "{}", self.log());
        self.log()
    }

    fn status(&mut self) -> ExitStatus {
        self.child.wait().unwrap()
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn logged_version(log: &str) -> u64 {
    log.lines()
        .find(|line| line.starts_with("hirsel dev: serving generation"))
        .unwrap()
        .split_once(", activation ")
        .unwrap()
        .1
        .split_once(',')
        .unwrap()
        .0
        .parse()
        .unwrap()
}

fn seed_old(fixture: &Fixture) -> (Value, StoreId) {
    let mut old = fixture.dev("old", &[]);
    old.wait_for(PUBLIC);
    let old_ref = fixture.state()[2]["active"].clone();
    let address = diff_law::dev_public_address(&old);
    diff_law::dev_call_entry(fixture, &address, "runner/dev_fixture_seed", &[]);
    let id = fixture.probe(&old, 1, 271828);
    old.stop();
    (old_ref, id)
}

fn activate_release_two(fixture: &Fixture, old_ref: &Value, id: StoreId) -> (Value, Vec<u8>, u64) {
    fixture.release(2);
    let mut changed = fixture.dev("changed", &[]);
    changed.wait_for(PUBLIC);
    let new_ref = fixture.state()[2]["active"].clone();
    let new_image = fs::read(fixture.executable(&new_ref)).unwrap();
    assert_ne!(old_ref["identity"], new_ref["identity"]);
    let log = changed.log();
    let version = logged_version(&log);
    assert!(version > 1);
    assert!(log.contains(&format!("installed activation {version}\n")));
    assert_eq!(fixture.probe(&changed, version, 271830), id);
    changed.stop();
    (new_ref, new_image, version)
}

fn restore_predecessor(
    fixture: &Fixture,
    outside: Fixture,
    old_ref: &Value,
    id: StoreId,
    activation: u64,
) -> u64 {
    // A second dev workspace installs OLD through the Catalog with the same Store selected.
    // The first workspace still holds its own saved locator for NEW.
    let store = fixture.store();
    let mut dev = outside.dev("outside-writer", &["--store", store.to_str().unwrap()]);
    dev.wait_for(PUBLIC);
    let log = dev.log();
    let old_version = logged_version(&log);
    assert!(old_version > activation);
    assert!(log.contains(&format!("installed activation {old_version}\n")));
    let active = &outside.state()[2]["active"];
    assert_eq!(active["identity"], old_ref["identity"]);
    assert_eq!(loopback_law::store_id(&store), id);
    let read = diff_law::dev_call_entry(
        &outside,
        &diff_law::dev_public_address(&dev),
        "runner/dev_fixture_read",
        &[],
    );
    assert_eq!(read["value"].as_u64(), Some(271828));
    dev.stop();
    old_version
}

#[test]
#[cfg(hirsel_fault_laws)]
fn release_cli_refuses_the_private_controller() {
    let law = PackageLaw::new();
    let store = law.path("unopened");
    let executable = place_starter::install_path().join("hirsel");
    let (controller, child) = Controller::spawn(
        Plan {
            invocation: 1,
            point: Point::DevStateBeforeRename,
            action: Action::Hold,
            occurrence: 1,
        },
        Duration::from_secs(30),
        |fd| {
            let mut command = Command::new(executable);
            command
                .args([CONTROLLER_FLAG, &fd.to_string(), "dev", "--store"])
                .arg(&store)
                .current_dir(law.dir.path())
                .env("XDG_CACHE_HOME", law.path("cache"))
                .stderr(std::process::Stdio::piped());
            command
        },
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(CONTROLLER_FLAG),
        "{output:?}"
    );
    controller.refused().unwrap();
    assert!(!store.exists());
}

#[test]
#[cfg(hirsel_fault_laws)]
fn package_dev_s1_recovers_before_state_publication_and_after_refused_edits() {
    let fixture = Fixture::fault_law();
    let before_state = fixture.fault("before-state", Point::DevStateBeforeRename, Action::Hold);
    assert_eq!(before_state.interrupt_at(), None);
    fixture.wait_unlocked();
    assert!(!fixture.law.path("runner/.hirsel-dev/state.json").exists());

    let (old_ref, id) = seed_old(&fixture);

    let mut live = fixture.dev("live", &[]);
    live.wait_for(PUBLIC);
    let children = live.children();
    fixture.law.write(
        "runner/dev_place.hirsel",
        format!("{FIXTURE}\n// same program\n"),
    );
    live.wait_for("hirsel dev: unchanged");
    assert_eq!(live.children(), children);
    fixture.release(1);
    live.wait_for("OLD reopened");
    assert!(live.log().contains("migration refused: Migration"));
    let live_ref = fixture.state()[2]["active"].clone();
    assert_eq!(old_ref["identity"], live_ref["identity"]);
    receipt_law::assert_install_refusal(&fixture, &live_ref);
    // A schema that faults over describe's empty store names the migration.
    fixture.release(3);
    live.wait_for("still serving: Migrate: the migration faulted");
    assert_eq!(fixture.probe(&live, 1, 271828), id);
    live.stop();
}

#[test]
#[cfg(hirsel_fault_laws)]
fn package_dev_s1_recovers_before_store_install() {
    let fixture = Fixture::fault_law();
    let (old_ref, id) = seed_old(&fixture);

    fixture.release(2);
    let before_cut = fixture.fault("before-cut", Point::InstallBeforeClaim, Action::Hold);
    let receipt = before_cut.interrupt_at().unwrap();
    assert_eq!(receipt.store, id);
    fixture.wait_unlocked();
    fixture.check_install_image(receipt, &fixture.state()[2]["pending"]["new"]);
    let mut recovered = fixture.dev("before-recovered", &[]);
    recovered.wait_for("OLD reopened");
    assert_eq!(fixture.probe(&recovered, 1, 271828), id);
    assert!(!recovered.stop().contains("installed activation"));

    let mut lost_before = fixture.fault("lost-before", Point::InstallBeforeClaim, Action::Exit);
    lost_before.wait_for("OLD reopened");
    assert_eq!(lost_before.receipt().unwrap().store, id);
    assert_eq!(fixture.probe(&lost_before, 1, 271828), id);
    assert!(!lost_before.stop().contains("installed activation"));
    activate_release_two(&fixture, &old_ref, id);
}

#[test]
fn dedicated_first_build_skips_packed_publication() {
    let fixture = Fixture::dedicated();
    let code = fixture.law.path("runner/.hirsel-dev/code");
    let recipes = code.join("recipes");
    let bodies = code.join("bodies");
    fs::create_dir_all(&recipes).unwrap();
    fs::create_dir_all(&bodies).unwrap();

    seed_old(&fixture);

    assert_eq!(fs::read_dir(recipes).unwrap().count(), 0);
    assert_eq!(fs::read_dir(bodies).unwrap().count(), 0);
}

#[test]
fn package_dev_s1_persistence_and_fencing() {
    let mut fixture = Fixture::dedicated();
    fixture.external_store = Some(fixture.law.path("external-store"));
    let (old_ref, id) = seed_old(&fixture);
    let (new_ref, new_image, version) = activate_release_two(&fixture, &old_ref, id);

    let mut same = fixture.dev("same", &[]);
    same.wait_for(PUBLIC);
    assert_eq!(fixture.probe(&same, version, 271830), id);
    let same = same.stop();
    assert!(same.contains(&format!("activation {version},")));
    assert!(!same.contains("installed activation"));

    let mut backend = fixture.dev("backend", &["--backend", "llvm"]);
    backend.wait_for(PUBLIC);
    let backend_ref = fixture.state()[2]["active"].clone();
    let backend_image = fixture.executable(&backend_ref);
    assert_eq!(backend_ref["identity"], new_ref["identity"]);
    assert_ne!(fs::read(backend_image).unwrap(), new_image);
    assert_eq!(fixture.probe(&backend, version, 271830), id);
    let backend = backend.stop();
    assert_eq!(logged_version(&backend), version);
    assert!(!backend.contains("installed activation"));

    let outside = restore_predecessor(&fixture, Fixture::dedicated(), &old_ref, id, version);
    let mut recovered = fixture.dev("outside-recovered", &[]);
    recovered.wait_for(PUBLIC);
    let new_version = logged_version(&recovered.log());
    assert!(new_version > outside);
    assert_eq!(fixture.probe(&recovered, new_version, 271830), id);
    assert!(recovered.stop().contains("installed activation"));
}

#[test]
#[cfg(hirsel_fault_laws)]
fn package_dev_s1_recovers_after_store_install() {
    let mut fixture = Fixture::fault_law();
    fixture.external_store = Some(fixture.law.path("external-store"));
    let (old_ref, id) = seed_old(&fixture);
    let (new_ref, _, version) = activate_release_two(&fixture, &old_ref, id);
    let outside = restore_predecessor(&fixture, Fixture::fault_law(), &old_ref, id, version);

    let lock = File::open(fixture.store()).unwrap();
    // SAFETY: acquire a writer lock on the test's own store for the held case.
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let mut held = fixture.dev("held", &[]);
    assert_eq!(held.status().code(), Some(2));
    assert!(held.log().contains("already supervising store"));
    drop(lock);

    let after_cut = fixture.fault("after-cut", Point::InstallClosedBeforeReply, Action::Hold);
    let receipt = after_cut.interrupt_at().unwrap();
    assert_eq!(receipt.store, id);
    fixture.wait_unlocked();
    let pending = fixture.state()[2]["pending"].clone();
    assert!(pending["installed"].is_null());
    fixture.check_install_image(receipt, &pending["new"]);
    let mut recovered = fixture.dev("after-recovered", &[]);
    recovered.wait_for(PUBLIC);
    let after_ref = fixture.state()[2]["active"].clone();
    assert_eq!(after_ref["identity"], new_ref["identity"]);
    let after_version = logged_version(&recovered.log());
    assert!(after_version > outside);
    assert_eq!(fixture.probe(&recovered, after_version, 271830), id);
    assert!(!recovered.stop().contains("installed activation"));

    // Release 4 keeps the schema and distinguishes its read from release 2.
    fixture.release(4);
    let mut lost_after = fixture.fault("lost-after", Point::InstallClosedBeforeReply, Action::Exit);
    lost_after.wait_for(PUBLIC);
    let receipt = lost_after.receipt().unwrap();
    assert_eq!(receipt.store, id);
    let lost_ref = fixture.state()[2]["active"].clone();
    fixture.check_install_image(receipt, &lost_ref);
    assert_ne!(lost_ref["identity"], after_ref["identity"]);
    let lost_version = logged_version(&lost_after.log());
    assert!(lost_version > after_version);
    assert_eq!(fixture.probe(&lost_after, lost_version, 271832), id);
    assert!(!lost_after.stop().contains("installed activation"));
}

#[test]
fn package_dev_public_identity_vectors() {
    Fixture::new().vectors();
}

#[test]
fn package_dev_s1_excludes_conflicting_store_supervisors() {
    let fixture = Fixture::new();
    // The selected directory can exceed the platform's Unix socket path limit.
    let supplied = fixture.law.path(&"supplied".repeat(16));
    fs::create_dir(&supplied).unwrap();
    fs::write(supplied.join("original"), b"user file").unwrap();
    let supplied = supplied.to_str().unwrap();
    let settings = fixture.law.path("dev.hcfg");
    fs::write(
        &settings,
        "host_v1.DevSession(host:DevHost(dev:Some(DevSettings(rescan:Some(10)))))",
    )
    .unwrap();
    let settings = settings.to_str().unwrap();
    let mut rejected = fixture.dev("fresh-supplied", &["--fresh", "--store", supplied]);
    assert_eq!(rejected.status().code(), Some(2));
    assert!(rejected.log().contains("cannot be combined"));
    let mut external = fixture.dev(
        "supplied",
        &[
            "--store",
            supplied,
            "--settings",
            settings,
            "--set",
            "host.dev.poll=10",
        ],
    );
    external.wait_for(PUBLIC);
    let at = diff_law::dev_public_address(&external);
    diff_law::dev_call_entry(&fixture, &at, "runner/dev_fixture_seed", &[]);
    let id = loopback_law::store_id(Path::new(supplied));
    let other_server = fixture.law.path("store");
    let runtime = fixture.law.path("other-runtime");
    fs::create_dir(&runtime).unwrap();
    let conflict = Command::new(&fixture.compiler)
        .args(["dev", other_server.to_str().unwrap(), "--store", supplied])
        .env("XDG_RUNTIME_DIR", runtime)
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
    let error = String::from_utf8_lossy(&conflict.stderr);
    assert!(error.contains("already supervising store"), "{error}");
    external.stop();
    let mut reopened = fixture.dev("supplied-reopened", &["--store", supplied]);
    reopened.wait_for(PUBLIC);
    assert_eq!(loopback_law::store_id(Path::new(supplied)), id);
    let read = diff_law::dev_call_entry(
        &fixture,
        &diff_law::dev_public_address(&reopened),
        "runner/dev_fixture_read",
        &[],
    );
    assert_eq!(read["value"].as_u64(), Some(271828));
    reopened.stop();
    assert_eq!(
        fs::read(Path::new(supplied).join("original")).unwrap(),
        b"user file"
    );
}

#[test]
fn package_dev_s1_store_ownership() {
    let fixture = Fixture::new();
    let supplied = fixture.law.path("supplied");
    fs::create_dir(&supplied).unwrap();
    fs::write(supplied.join("original"), b"user file").unwrap();

    let mut original = fixture.dev("original", &[]);
    original.wait_for(PUBLIC);
    original.stop();
    let lock_dir = |p: &Path| {
        let f = File::open(p).unwrap();
        // SAFETY: descriptor points to this test's store directory.
        assert_eq!(
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        f
    };
    let store = fixture.store();
    let outside = Fixture::new();
    let mut rejected = outside.dev("owned", &["--store", store.to_str().unwrap()]);
    assert_eq!(rejected.status().code(), Some(2));
    assert!(rejected.log().contains("is a dev-owned store generation"));
    let lock = lock_dir(&store);
    let inode = lock.metadata().unwrap().ino();
    let mut fresh = fixture.dev("fresh", &["--fresh"]);
    fresh.wait_for(PUBLIC);
    fresh.stop();
    let stores = store.parent().unwrap();
    let new_store = stores.join("2");
    let lock2 = lock_dir(&new_store);
    let mut second_fresh = fixture.dev("fresh-again", &["--fresh"]);
    second_fresh.wait_for(PUBLIC);
    second_fresh.stop();
    drop(lock2);
    fs::rename(&new_store, stores.join("4")).unwrap();
    fs::rename(stores.join("3"), stores.join("5")).unwrap();
    fixture.law.write(
        "runner/.hirsel-dev/stores/4/keep.hirsel",
        "fn keep() -> u64 { 45u64 }\n",
    );
    // Source paths cannot name `.hirsel-dev`, so the overlap arrives through a link.
    let manifest = fs::read_to_string(fixture.law.path("runner/hirsel.hcfg")).unwrap();
    fixture.law.write(
        "runner/hirsel.hcfg",
        manifest.replacen("sources: [", r#"sources: [("keep.hirsel", "keep"),"#, 1),
    );
    symlink(
        ".hirsel-dev/stores/4/keep.hirsel",
        fixture.law.path("runner/keep.hirsel"),
    )
    .unwrap();
    // Keep the marker and its inode, but put two ineligible generations below it.
    symlink(&supplied, &new_store).unwrap();
    fs::create_dir(stores.join("3")).unwrap();
    fs::write(stores.join("3/keep"), b"unowned").unwrap();
    fs::write(stores.join("current"), b"5\n").unwrap();
    let mut later = fixture.dev("later", &[]);
    later.wait_for(PUBLIC);
    later.stop();

    assert_eq!(fs::metadata(&store).unwrap().ino(), inode);
    assert!(fs::symlink_metadata(new_store).unwrap().is_symlink());
    assert_eq!(fs::read(stores.join("3/keep")).unwrap(), b"unowned");
    assert!(stores.join("4/keep.hirsel").is_file());
    assert_eq!(fs::read(supplied.join("original")).unwrap(), b"user file");
}

// RUNNER-SPEC §14.6 "Who supplies a fate": `hirsel dev` passes `Release` on every
// install it runs into its store. Release leaves a held row `Waiting` with NEW's
// identity digest as its stamp, `cancel` false, and its attempt and due time
// unchanged; NEW's head then runs attempt n + 1 on NEW's code, once.
#[test]
#[cfg(hirsel_fault_laws)]
fn package_dev_releases_held_runs() {
    let fixture = Fixture::fault_law();
    let mut old = fixture.dev("old", &[]);
    old.wait_for(PUBLIC);
    diff_law::dev_call_entry(
        &fixture,
        &diff_law::dev_public_address(&old),
        "runner/dev_fixture_seed_held",
        &[],
    );
    let id = loopback_law::store_id(&fixture.store());
    old.stop();

    // A hot redeploy: the loop serves OLD, then the source changes under it.
    let mut live = fixture.fault("held-live", Point::InstallClosedBeforeReply, Action::Hold);
    live.wait_for(PUBLIC);
    fixture.release(2);
    let receipt = live.receipt().unwrap();
    let log = live.log();
    assert!(
        !log.contains("migration refused"),
        "the held run's install did not commit:\n{log}"
    );
    assert_eq!(receipt.store, id);
    live.child.kill().unwrap();
    live.child.wait().unwrap();
    fixture.wait_unlocked();

    // The install committed and NEW's head has not started: read the settled row.
    let new_ref = fixture.state()[2]["pending"]["new"].clone();
    fixture.check_install_image(receipt, &new_ref);
    let identity: Vec<u8> = serde_json::from_value(new_ref["identity"].clone()).unwrap();
    let identity = hirsel_core_ids::hex::encode(&identity);
    let held = |dev: &Dev| {
        let answer = diff_law::dev_call_entry(
            &fixture,
            &diff_law::dev_public_address(dev),
            "runner/dev_fixture_read_held",
            &["--identity", &identity],
        );
        answer["value"].as_str().unwrap().to_owned()
    };

    // Recover NEW with trigger execution paused by the fixture so we can inspect
    // the row the install committed before another attempt can change it.
    let mut inspect = fixture.dev("held-inspect", &["--", "inspect-held"]);
    inspect.wait_for(PUBLIC);
    assert_eq!(loopback_law::store_id(&fixture.store()), id);
    assert_eq!(
        held(&inspect),
        "waiting=true parked=false cancel=false stamped=true attempt=1 due=7"
    );
    assert!(!inspect.stop().contains("installed activation"));

    let mut recovered = fixture.dev("held-recovered", &[]);
    recovered.wait_for(PUBLIC);
    assert_eq!(
        fixture.state()[2]["active"]["identity"],
        new_ref["identity"]
    );
    assert_eq!(held(&recovered), "returned=2002");
    assert!(!recovered.stop().contains("installed activation"));
}

// packages.md `[program]`: a package that declares its run configuration is the
// build's only source of `build.root_limit`, `--dir` and `--grant`, and dev's build is one
// such build. Its first `dirs` path is the Dir slot dev's launch fills with the
// store, so the place opens the store and serves through dev's listener.
#[test]
fn package_dev_takes_grants_from_program() {
    let fixture = Fixture::new();
    let manifest = fs::read_to_string(fixture.law.path("runner/hirsel.hcfg")).unwrap();
    let entry = r#"Program(module: Some("runner"), function: Some("dev_fixture"),"#;
    assert!(manifest.contains(entry));
    fixture.law.write(
        "runner/hirsel.hcfg",
        manifest
            .replace(
                "program: Some(",
                "build: Some(Build(root_limit: Some(1610612736))),\n    program: Some(",
            )
            .replacen(
                entry,
                r#"Program(module: Some("runner"), function: Some("dev_fixture"),
                grants: Some([Dir("."), Clock, Random, Tasks, Process, Stderr, Telemetry,
                    Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535))]),"#,
                1,
            ),
    );
    let mut dev = fixture.dev("program", &[]);
    dev.wait_for(PUBLIC);
    let stdout = fs::read_to_string(&dev.output).unwrap();
    assert!(!stdout.contains("Module placement (PACK-7)"), "{stdout}");
    let address = stdout
        .lines()
        .find_map(|line| line.strip_prefix(PUBLIC))
        .and_then(|rest| rest.strip_suffix(" place=runner"))
        .unwrap();
    // Consumers that never saw stdout find the same OS-assigned port in the
    // session's dev state and in its status reply.
    let recorded: Value = serde_json::from_slice(
        &fs::read(fixture.law.path("runner/.hirsel-dev/addresses.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(recorded["public"], address, "{recorded}");
    let status = Command::new(&fixture.compiler)
        .args(["status", "--context", "dev", "--json", "runner"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["result"]["addresses"]["public"], address, "{status}");
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        socket,
        "GET /hirsel/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    let status: Value = serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(status["phase"], "ready");
    let help = Command::new(&fixture.compiler)
        .args([
            "call",
            "--url",
            &format!("ws://{address}/hirsel"),
            "--",
            "--help",
        ])
        .current_dir(fixture.law.dir.path())
        .output()
        .unwrap();
    assert!(
        help.status.success(),
        "{}",
        String::from_utf8_lossy(&help.stderr)
    );
    assert!(String::from_utf8_lossy(&help.stdout).contains("runner/dev_fixture_read"));
    assert!(dev.stop().contains("activation 1,"));
    place_starter::keyed_place_wire(&fixture);
}

#[test]
fn package_dev_watch_reports_progress_until_first_release_serves() {
    let fixture = Fixture::new();
    fixture
        .law
        .write("runner/dev_place.hirsel", "pub fn broken(");
    let mut dev = fixture.dev("watch-progress", &[]);
    dev.wait_for("Building the first release");
    dev.wait_for("watching for changes. Save a fix to try again.");
    let before = fs::read_to_string(&dev.output).unwrap();
    assert!(
        !before.contains("Open ") && !before.contains("Sign in "),
        "{before}"
    );
    fixture.release(0);
    dev.wait_for("Rebuilding after a save");
    dev.wait_for(PUBLIC);
    dev.wait_for("Open http://127.0.0.1:");
    dev.stop();
}

#[test]
fn package_dev_wait_reports_failed_edit_and_serving_predecessor() {
    receipt_law::check_failed_edit();
}
