use super::PackageLaw;
use crate::launcher::{
    dev::{self, Open},
    session::{HostReply, InstallRefusal},
    store_open::StoreId,
};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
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
    allowance: String,
    cc: PathBuf,
    trace_commit: bool,
    dev_args: &'static [&'static str],
}

impl Fixture {
    /// The install laws execute each generation's seed/probe and interrupt its install process.
    /// A loopback UDP bind grant selects the dedicated executor for those generations.
    fn dedicated() -> Self {
        Self {
            // The source driver links the standalone fault fixture against the host libc,
            // where the install law can interpose the reply write and Store lock.
            compiler: place_starter::input("HIRSEL_DEV_TEST_DRIVER"),
            dev_args: &[
                "--grant",
                "Net=Listen 127.0.0.1/32 0-65535;UdpBind 127.0.0.1/32 32000-32000",
            ],
            ..Self::new()
        }
    }

    fn new() -> Self {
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
        let seed = place_starter::input("HIRSEL_DEV_TEST_CACHE");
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
        let super::Link::Driver(cc) = options.link else {
            unreachable!()
        };
        let fixture = Self {
            law,
            compiler: place_starter::install_path().join("hirsel"),
            runtime: options.runtime.canonicalize().unwrap(),
            allowance: ALLOWANCE.to_string(),
            cc,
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
        self.launch(label, args, None)
    }

    fn fault(&self, label: &str, mode: &str) -> (Dev, PathBuf) {
        let marker = self.law.path(&format!("{label}.cut"));
        (self.launch(label, &[], Some((mode, &marker))), marker)
    }

    fn prepare_faults(&self) {
        self.law.write(
            "fault.c",
            include_str!("../../testdata/dev_install_fault.c"),
        );
        let output = Command::new(&self.cc)
            .args(["-shared", "-fPIC", "-o"])
            .arg(self.law.path("fault.so"))
            .arg(self.law.path("fault.c"))
            .arg("-ldl")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn launch(&self, label: &str, args: &[&str], fault: Option<(&str, &Path)>) -> Dev {
        let output = self.law.path(&format!("{label}.stdout"));
        let error = self.law.path(&format!("{label}.stderr"));
        let mut command = place_starter::fixture_command(self, "dev");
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
        if let Some((mode, marker)) = fault {
            let preload = match hirsel_core_driver::host::HOST_TARGET.object_format() {
                hirsel_core_layout::ObjectFormat::Elf => "LD_PRELOAD",
                hirsel_core_layout::ObjectFormat::MachO => "DYLD_INSERT_LIBRARIES",
            };
            command
                .env(preload, self.law.path("fault.so"))
                .env("LAW_DEV_FAULT", mode)
                .env("LAW_DEV_MARKER", marker);
        }
        Dev {
            child: command.spawn().unwrap(),
            output,
            error,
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

    fn store(&self) -> PathBuf {
        self.law.path("runner/.hirsel-dev/stores/1")
    }

    fn wait_unlocked(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let lock = File::open(self.store().join("LOCK")).unwrap();
        loop {
            // SAFETY: the descriptor belongs to the fixture and is held only for this check.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "parent death did not release LOCK"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn probe(
        &self,
        executable: &Path,
        expected: Option<StoreId>,
        version: u64,
        value: u64,
    ) -> StoreId {
        let store = File::open(self.store()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let scratch = self.law.path("runner/.hirsel-dev/scratch");
        let description = crate::sdk_command::describe_at(
            executable,
            ALLOWANCE,
            Duration::from_secs(10),
            Some(self.law.dir.path()),
        )
        .unwrap();
        let (_, binding) = hirsel_sdk::Describe::read_with_identity(&description).unwrap();
        let mut ingress =
            dev::DevIngress::start(Some(&place_starter::platform_host()), &scratch, None).unwrap();
        let Open::Ready(child, Some(proof)) = dev::open(
            dev::command(executable, ALLOWANCE, expected, Some(1), None, &[]),
            self.law.dir.path(),
            (&mut ingress, &listener, 1),
            &scratch,
            store.as_raw_fd(),
            |ready| ready.check_registration(Some(version), expected, ALLOWANCE, binding),
            crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap(),
            None,
            None,
            None,
            || false,
        )
        .unwrap() else {
            panic!("plain reopen failed for {}", executable.display());
        };
        assert_eq!(proof.version, version);
        let get = |path| {
            let mut socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            write!(
                socket,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut answer = String::new();
            socket.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 200 "), "{path}: {answer}");
            answer.split_once("\r\n\r\n").unwrap().1.to_owned()
        };
        let status: Value = serde_json::from_str(&get("/hirsel/status")).unwrap();
        assert_eq!(status["phase"], "ready");
        assert_eq!(status["n_place"], ALLOWANCE);
        drop(child);
        let read = Command::new(executable)
            .arg("read-fixture")
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&read.stderr).contains(&format!("fixture value {value}\n")),
            "{}",
            String::from_utf8_lossy(&read.stderr)
        );
        (proof.store_hi, proof.store_lo)
    }

    fn install(&self, image: &Path, id: StoreId, predecessor: &Value) -> Option<HostReply> {
        let store = File::open(self.store()).unwrap();
        let scratch = self.law.path("runner/.hirsel-dev/scratch");
        let digest = serde_json::from_value(predecessor["identity"].clone()).unwrap();
        let command = dev::command(image, ALLOWANCE, Some(id), None, Some(digest), &[]);
        dev::install(
            command,
            self.law.dir.path(),
            &scratch,
            store.as_raw_fd(),
            crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap(),
            None,
            || false,
        )
        .unwrap()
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

    fn interrupt_at(mut self, marker: &Path) {
        let deadline = Instant::now() + Duration::from_secs(300);
        while !marker.exists() {
            assert!(
                self.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "waiting for {}: {}",
                marker.display(),
                self.log()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
        self.child.kill().unwrap();
        self.child.wait().unwrap();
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

fn seed_old(fixture: &Fixture) -> (Value, PathBuf, StoreId) {
    let mut old = fixture.dev("old", &[]);
    old.wait_for(PUBLIC);
    let old_ref = fixture.state()[2]["active"].clone();
    let old_image = fixture.executable(&old_ref);
    let first = old.stop();
    assert!(first.contains("activation 1,"));
    let seeded = Command::new(&old_image)
        .arg("seed-fixture")
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let id = fixture.probe(&old_image, None, 1, 271828);
    // Dev prunes a generation once a later one supersedes it, so the outside writer that
    // reinstalls the predecessor holds its own copy of the image.
    let held = fixture.law.path("predecessor");
    fs::create_dir_all(&held).unwrap();
    let held = held.join("place");
    fs::copy(&old_image, &held).unwrap();
    (old_ref, held, id)
}

fn activate_release_two(fixture: &Fixture, old_ref: &Value) -> (Value, PathBuf, u64) {
    fixture.release(2);
    let mut changed = fixture.dev("changed", &[]);
    changed.wait_for(PUBLIC);
    let new_ref = fixture.state()[2]["active"].clone();
    let new_image = fixture.executable(&new_ref);
    assert_ne!(old_ref["identity"], new_ref["identity"]);
    let changed = changed.stop();
    let version: u64 = changed
        .split_once("installed activation ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(version > 1);
    assert!(changed.contains(&format!("activation {version},")));
    // Dev prunes a generation once a later one supersedes it (such as a backend switch),
    // so preserve a copy of the release-two image for later comparison and install checks.
    let held = fixture.law.path("release-two");
    fs::create_dir_all(&held).unwrap();
    let held = held.join("place");
    fs::copy(&new_image, &held).unwrap();
    (new_ref, held, version)
}

fn restore_predecessor(
    fixture: &Fixture,
    old_ref: &Value,
    old_image: &Path,
    new_ref: &Value,
    new_image: &Path,
    id: StoreId,
) {
    // A non-dev writer can install after a dev supervisor stops its predecessor.
    let old_version = match fixture.install(old_image, id, new_ref) {
        Some(HostReply::Installed(version, false)) => version,
        reply => panic!("outside writer did not install: {reply:?}"),
    };
    let binding: Vec<u8> = serde_json::from_value(old_ref["identity"].clone()).unwrap();
    assert_eq!(
        fixture.install(new_image, id, new_ref),
        Some(HostReply::InstallRefused(InstallRefusal::Predecessor(
            binding
        )))
    );
    assert_eq!(fixture.probe(old_image, Some(id), old_version, 271828), id);
}

#[test]
fn package_dev_s1_recovers_before_state_publication_and_after_refused_edits() {
    let fixture = Fixture::dedicated();
    fixture.prepare_faults();
    let (before_state, cut) = fixture.fault("before-state", "hold-state");
    before_state.interrupt_at(&cut);
    fixture.wait_unlocked();
    assert!(!fixture.law.path("runner/.hirsel-dev/state.json").exists());

    let (old_ref, old_image, id) = seed_old(&fixture);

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
    live.stop();
    assert_eq!(fixture.probe(&old_image, Some(id), 1, 271828), id);
}

#[test]
fn package_dev_s1_recovers_before_store_install() {
    let fixture = Fixture::dedicated();
    fixture.prepare_faults();
    let (old_ref, old_image, id) = seed_old(&fixture);

    fixture.release(2);
    let (before_cut, cut) = fixture.fault("before-cut", "hold-before");
    before_cut.interrupt_at(&cut);
    fixture.wait_unlocked();
    let mut recovered = fixture.dev("before-recovered", &[]);
    recovered.wait_for("OLD reopened");
    assert!(!recovered.stop().contains("installed activation"));
    assert_eq!(fixture.probe(&old_image, Some(id), 1, 271828), id);

    let (mut lost_before, cut) = fixture.fault("lost-before", "exit-before");
    lost_before.wait_for("OLD reopened");
    assert!(cut.exists());
    assert!(!lost_before.stop().contains("installed activation"));
    assert_eq!(fixture.probe(&old_image, Some(id), 1, 271828), id);
    activate_release_two(&fixture, &old_ref);
}

#[test]
fn package_dev_s1_persistence_and_fencing() {
    let fixture = Fixture::dedicated();
    let (old_ref, old_image, id) = seed_old(&fixture);
    let (new_ref, new_image, version) = activate_release_two(&fixture, &old_ref);

    let mut same = fixture.dev("same", &[]);
    same.wait_for(PUBLIC);
    let same = same.stop();
    assert!(same.contains(&format!("activation {version},")));
    assert!(!same.contains("installed activation"));
    assert_eq!(fixture.probe(&new_image, Some(id), version, 271830), id);

    let mut backend = fixture.dev("backend", &["--backend", "llvm"]);
    backend.wait_for(PUBLIC);
    let backend_ref = fixture.state()[2]["active"].clone();
    let backend_image = fixture.executable(&backend_ref);
    assert_eq!(backend_ref["identity"], new_ref["identity"]);
    assert_ne!(
        fs::read(backend_image).unwrap(),
        fs::read(&new_image).unwrap()
    );
    let backend = backend.stop();
    assert_eq!(logged_version(&backend), version);
    assert!(!backend.contains("installed activation"));

    restore_predecessor(&fixture, &old_ref, &old_image, &new_ref, &new_image, id);
}

#[test]
fn package_dev_s1_recovers_after_store_install() {
    let fixture = Fixture::dedicated();
    fixture.prepare_faults();
    let (old_ref, old_image, id) = seed_old(&fixture);
    let (new_ref, new_image, _) = activate_release_two(&fixture, &old_ref);
    restore_predecessor(&fixture, &old_ref, &old_image, &new_ref, &new_image, id);

    let lock = File::open(fixture.store().join("LOCK")).unwrap();
    // SAFETY: acquire a writer lock on the test's own store for the held case.
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let mut held = fixture.dev("held", &[]);
    assert_eq!(held.status().code(), Some(2));
    assert!(held.log().contains("Held"));
    drop(lock);

    let (after_cut, cut) = fixture.fault("after-cut", "hold-after");
    after_cut.interrupt_at(&cut);
    fixture.wait_unlocked();
    let pending = fixture.state()[2]["pending"].clone();
    assert!(pending["installed"].is_null());
    let mut recovered = fixture.dev("after-recovered", &[]);
    recovered.wait_for(PUBLIC);
    let after_ref = fixture.state()[2]["active"].clone();
    assert_eq!(after_ref["identity"], new_ref["identity"]);
    let after = recovered.stop();
    assert!(!after.contains("installed activation"));
    let after_version = logged_version(&after);
    assert_eq!(
        fixture.probe(
            &fixture.executable(&after_ref),
            Some(id),
            after_version,
            271830
        ),
        id
    );

    // Release 4 keeps the schema and distinguishes its read from release 2.
    fixture.release(4);
    let (mut lost_after, cut) = fixture.fault("lost-after", "exit-after");
    lost_after.wait_for(PUBLIC);
    assert!(cut.exists());
    let lost_ref = fixture.state()[2]["active"].clone();
    assert_ne!(lost_ref["identity"], after_ref["identity"]);
    let lost = lost_after.stop();
    assert!(!lost.contains("installed activation"));
    assert_eq!(
        fixture.probe(
            &fixture.executable(&lost_ref),
            Some(id),
            logged_version(&lost),
            271832
        ),
        id
    );
}

#[test]
fn package_dev_public_identity_vectors() {
    Fixture::new().vectors();
}

#[test]
fn package_dev_s1_excludes_conflicting_store_supervisors() {
    let fixture = Fixture::new();
    let supplied = fixture.law.path("supplied");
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
    let supplied = supplied.to_str().unwrap();

    let mut original = fixture.dev("original", &[]);
    original.wait_for(PUBLIC);
    original.stop();
    let store = fixture.store();
    let lock = File::open(store.join("LOCK")).unwrap();
    let inode = lock.metadata().unwrap().ino();
    // SAFETY: this descriptor points to this test's store lock.
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let mut fresh = fixture.dev("fresh", &["--fresh"]);
    fresh.wait_for(PUBLIC);
    fresh.stop();
    let mut second_fresh = fixture.dev("fresh-again", &["--fresh"]);
    second_fresh.wait_for(PUBLIC);
    second_fresh.stop();

    let stores = store.parent().unwrap();
    let new_store = stores.join("2");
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
    symlink(supplied, &new_store).unwrap();
    fs::create_dir(stores.join("3")).unwrap();
    fs::write(stores.join("3/keep"), b"unowned").unwrap();
    fs::write(stores.join("current"), b"5\n").unwrap();
    let mut later = fixture.dev("later", &[]);
    later.wait_for(PUBLIC);
    later.stop();

    assert_eq!(fs::metadata(store.join("LOCK")).unwrap().ino(), inode);
    assert!(fs::symlink_metadata(new_store).unwrap().is_symlink());
    assert_eq!(fs::read(stores.join("3/keep")).unwrap(), b"unowned");
    assert!(stores.join("4/keep.hirsel").is_file());
    assert_eq!(
        fs::read(Path::new(supplied).join("original")).unwrap(),
        b"user file"
    );
}

// RUNNER-SPEC §14.6 "Who supplies a fate": `hirsel dev` passes `Release` on every
// install it runs into its store. Release leaves a held row `Waiting` with NEW's
// identity digest as its stamp, `cancel` false, and its attempt and due time
// unchanged; NEW's head then runs attempt n + 1 on NEW's code, once.
#[test]
fn package_dev_releases_held_runs() {
    let fixture = Fixture::dedicated();
    fixture.prepare_faults();
    let mut old = fixture.dev("old", &[]);
    old.wait_for(PUBLIC);
    let old_image = fixture.executable(&fixture.state()[2]["active"]);
    old.stop();
    let seeded = Command::new(&old_image).arg("seed-held").output().unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );

    // A hot redeploy: the loop serves OLD, then the source changes under it.
    let (mut live, cut) = fixture.fault("held-live", "hold-after");
    live.wait_for(PUBLIC);
    fixture.release(2);
    let deadline = Instant::now() + Duration::from_secs(300);
    while !cut.exists() {
        let log = live.log();
        assert!(
            !log.contains("migration refused") && Instant::now() < deadline,
            "the held run's install did not commit:\n{log}"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    live.interrupt_at(&cut);
    fixture.wait_unlocked();

    // The install committed and NEW's head has not started: read the settled row.
    let new_ref = fixture.state()[2]["pending"]["new"].clone();
    let new_image = fixture.executable(&new_ref);
    let identity: Vec<u8> = serde_json::from_value(new_ref["identity"].clone()).unwrap();
    let identity = hirsel_core_ids::hex::encode(&identity);
    let held = |image: &Path| {
        let read = Command::new(image)
            .args(["read-held", &identity])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&read.stderr).into_owned();
        assert!(read.status.success(), "{stderr}");
        stderr
            .lines()
            .find_map(|line| line.strip_prefix("held "))
            .unwrap_or_else(|| panic!("no held line: {stderr}"))
            .to_owned()
    };
    assert_eq!(
        held(&new_image),
        "waiting=true parked=false cancel=false stamped=true attempt=1 due=7"
    );

    // Dev recovers through a plain reopen of NEW, which serves, and installs nothing again.
    let mut recovered = fixture.dev("held-recovered", &[]);
    recovered.wait_for(PUBLIC);
    assert_eq!(
        fixture.state()[2]["active"]["identity"],
        new_ref["identity"]
    );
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
