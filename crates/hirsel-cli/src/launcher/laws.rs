//! The launcher's laws (docs/spec/launch.md "Laws"; RUNNER-SPEC §14.3-§14.5), run on the
//! launcher's one state loop with stand-in children: shell scripts that take the
//! descriptors of launch.md "Child modes" and behave as the law needs. The real-place
//! halves (a NEW head opening the store only after OLD closed it) are the platform host's.
use super::session::tests::serve_fixture as serve;
use super::session::*;
use super::{Image, Images, Launcher, Lifecycle::*, bootstrap::Bootstrap, hex};
use std::collections::BTreeSet;
use std::fs;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Stand-in images: an assembly name's first byte picks a script. Objects are files named
/// by the hex of a 32-byte name.
pub(super) struct Scripts {
    scripts: Vec<PathBuf>,
    compiler: Option<u8>,
    objects: PathBuf,
    edge: Option<std::sync::Arc<super::EdgeHost>>,
}

impl Images for Scripts {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let path = self
            .scripts
            .get(if assembly == super::CERTS_ASSEMBLY {
                0
            } else {
                assembly[0] as usize
            })
            .ok_or("no such image")?
            .clone();
        Ok(Image {
            sealed: Vec::new(),
            artifact: super::Artifact::Executable {
                path,
                file: super::ImageFile::Script,
            },
            services: hirsel_launch::Services {
                compiler: self.compiler == Some(assembly[0]),
                ..Default::default()
            },
            digest: [assembly[0]; 32],
            assembly,
            n_place: 1 << 16,
            prefix: Vec::new(),
            recording: false,
            edge: self.edge.clone(),
        })
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.resolve(digest)
    }

    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        _: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
    ) -> std::io::Result<u64> {
        let kept: BTreeSet<_> = keep.iter().map(|k| hex::encode(k)).collect();
        let mut removed = 0;
        for entry in fs::read_dir(&self.objects)? {
            let entry = entry?;
            if !kept.contains(entry.file_name().to_str().unwrap()) {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

fn images(dir: &Path, scripts: &[&str]) -> Scripts {
    let objects = dir.join("objects");
    fs::create_dir_all(&objects).unwrap();
    let scripts = scripts
        .iter()
        .enumerate()
        .map(|(i, body)| {
            let path = dir.join(format!("image-{i}"));
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        })
        .collect();
    Scripts {
        scripts,
        objects,
        compiler: None,
        edge: None,
    }
}

pub(super) struct Rig<I = Scripts> {
    pub(super) dir: tempfile::TempDir,
    pub(super) launcher: Launcher<I>,
}

/// A rig whose image `i` is the shell script body `scripts[i]`.
fn rig(scripts: &[&str]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let launcher = Launcher::new(&state, Leader, || Ok(images(dir.path(), scripts))).unwrap();
    Rig { dir, launcher }
}

/// A serving stand-in that runs until SIGTERM and then exits 0 with no report.
const SLEEP: &str = "trap 'exit 0' TERM\nwhile :; do sleep 0.02; done";

/// A stand-in that is one process with no descendant, so that once it is killed nothing
/// still holds the group's listener (possible for descendants without delegation).
const SINGLE: &str = "exec sleep 30";

pub(super) fn group() -> Group {
    Group {
        name: "g".into(),
        incarnation: 1,
    }
}

pub(super) fn attempt(n: u64) -> Attempt {
    Attempt { hi: n, lo: n }
}

fn launch(image: u8, workdir: &Path, mode: Mode) -> Request {
    let mut assembly = vec![0; 32];
    assembly[0] = image;
    Request::Start(Launch {
        group: group(),
        assembly,
        workdir: workdir.to_str().unwrap().into(),
        args: vec!["app".into()],
        mode,
        recording: None,
    })
}

fn serving(g: u64) -> Child {
    Child {
        group: group(),
        role: Role::Serving(g),
    }
}

fn role(role: Role) -> Child {
    Child {
        group: group(),
        role,
    }
}

fn ended(events: &[Event], child: &Child) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Ended(c, _) if c == child))
}

impl<I: Images> Rig<I> {
    fn work(&self) -> PathBuf {
        self.dir.path().to_owned()
    }

    pub(super) fn ask(&mut self, request: Request) -> Vec<Event> {
        self.launcher.ask_request(request)
    }

    pub(super) fn bind(&mut self) -> std::net::SocketAddr {
        let bind = Request::Bind(group(), "127.0.0.1:0".into());
        let events = self.ask(bind);
        let address = self.launcher.listener_addr(&group()).unwrap();
        assert_eq!(events, [Event::Bound(group(), address.to_string())]);
        address
    }

    /// Run the loop until `done` holds for the events seen so far, and return them.
    pub(super) fn until(&mut self, done: impl Fn(&[Event]) -> bool) -> Vec<Event> {
        let end = Instant::now() + Duration::from_secs(10);
        let mut seen = self.launcher.take_events();
        while !done(&seen) {
            assert!(Instant::now() < end, "timed out with {seen:?}");
            self.launcher.turn(Duration::from_millis(20)).unwrap();
            seen.extend(self.launcher.take_events());
        }
        seen
    }

    /// Run the loop for `period` and return every event.
    fn idle(&mut self, period: Duration) -> Vec<Event> {
        let end = Instant::now() + period;
        let mut seen = self.launcher.take_events();
        while Instant::now() < end {
            self.launcher.turn(Duration::from_millis(10)).unwrap();
            seen.extend(self.launcher.take_events());
        }
        seen
    }

    fn inventory(&mut self) -> (Vec<ChildState>, Vec<Group>) {
        match self.ask(Request::Hello).as_slice() {
            [Event::Inventory(children, cold, _)] => (children.clone(), cold.clone()),
            other => panic!("Hello answered {other:?}"),
        }
    }
}

#[path = "store_control_law.rs"]
mod store_control_law;

#[test]
fn launch_identity_is_the_verified_image() {
    use super::objects::Records;
    use super::stores::Stores;
    use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::{Identity, release_recipe};
    use rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256;
    use std::process::Command;

    // The replacement happens after the real store has checked the image and
    // before the launcher execs it. The next resolve sees the replacement.
    struct SwapImage {
        stores: Stores,
        replacement: PathBuf,
    }
    impl Images for SwapImage {
        fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
            let image = self.stores.resolve(assembly)?;
            let super::Artifact::Executable { path, .. } = &image.artifact else {
                unreachable!("the store resolves a linked image")
            };
            fs::rename(&self.replacement, path).unwrap();
            Ok(image)
        }

        fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
            self.stores.for_image(digest)
        }

        fn collect(
            &self,
            keep: &BTreeSet<[u8; 32]>,
            reserved: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
        ) -> std::io::Result<u64> {
            self.stores.collect(keep, reserved)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let options = hirsel_core_driver::test_fixtures::native_options(
        hirsel_compiler_id::IDENTITY,
        hirsel_core_driver::Backend::Cranelift,
        work,
    );
    let source = work.join("launch-identity.c");
    fs::write(
        &source,
        r#"
#include "hirsel_core_rt_host.h"
#include <fcntl.h>
#include <string.h>
#include <unistd.h>

static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg,
                     HirselCoreMainResult *result) {
    uint8_t digest[32];
    if (hirsel_core_launch_word(ctx, 1, 0) != sizeof(digest)) return 1;
    for (size_t i = 0; i < sizeof(digest); ++i)
        digest[i] = hirsel_core_launch_word(ctx, 2, i);
    int out = hirsel_core_launch_word(ctx, 12, 0)
        ? open("observed", O_WRONLY | O_CREAT | O_EXCL, 0600) : 1;
    if (out < 0 || write(out, digest, sizeof(digest)) != sizeof(digest)) return 1;
    result->kind = 0;
    return 0;
}

int main(int argc, char **argv) {
    HirselCoreView args[argc];
    for (int i = 1; i < argc; ++i)
        args[i - 1] = (HirselCoreView){(const uint8_t *)argv[i], strlen(argv[i])};
    const HirselCoreOsConfig config = {
        .root_limit = 1048576, .args = args, .args_len = argc - 1,
        .stdout_fd = 1, .stderr_fd = 2,
    };
    return hirsel_core_os_run(&config, NULL, entry);
}
"#,
    )
    .unwrap();
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("../hirsel-core-rt/include");
    let hirsel_core_driver::Link::Driver(cc) = &options.link else {
        unreachable!()
    };
    let result = Command::new(cc)
        .arg("-I")
        .arg(include)
        .arg(source)
        .arg(&options.runtime)
        .args(crate::host::fixtures::RUNTIME_LIBRARIES)
        .arg("-o")
        .arg(&options.output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(&options.output).unwrap();
    let rustls::SupportedCipherSuite::Tls13(suite) = TLS13_AES_128_GCM_SHA256 else {
        unreachable!();
    };
    let expected = suite.common.hash_provider.hash(&bytes);
    let digest = ContentHash(expected.as_ref().try_into().unwrap());
    let standalone = Command::new(&options.output).output().unwrap();
    assert!(standalone.status.success(), "{standalone:?}");
    assert_eq!(standalone.stdout, digest.0);

    let state = work.join("state");
    let objects = state.join("objects");
    fs::create_dir_all(&objects).unwrap();
    let records = Records::open(&objects).unwrap();
    let recipe = release_recipe::Recipe {
        exports: vec![hirsel_core_ir::release_recipe::Export::serve(
            Identity::plain(DefPath::from_full("app@1/main/main").unwrap()),
            ContentHash([0; 32]),
            ContentHash::default(),
            hirsel_core_ir::release_recipe::Serve::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        foreign_modules: vec![],
        foreign_archives: vec![],
        toolchain: vec![],
        prepared: vec![],
        values: vec![],
        launch: release_recipe::Launch {
            backend: release_recipe::Backend::Cranelift,
            target: options.target,
            root_limit: 1 << 20,
            n_place: 1 << 16,
            exit_status: true,
            sizing: None,
            grants: vec![],
        },
    };
    let recipe = CodeStore::new(state.join("code"))
        .put(ObjectKind::Recipe, &recipe.encode())
        .unwrap()
        .hash;
    let toolchain = ContentHash([0; 32]);
    let record = hirsel_core_driver::AssemblyRecord::new(
        recipe,
        toolchain,
        ContentHash::default(),
        &bytes,
        false,
    );
    let identity = record.identity;
    assert_eq!(record.digest, digest);
    records
        .put_assembly(
            &record,
            super::objects::AssembledArtifact::Executable(&bytes),
        )
        .unwrap();
    drop(records);
    let replacement = work.join("replacement");
    fs::write(&replacement, b"#!/bin/sh\ntouch incorrectly-executed\n").unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o500)).unwrap();
    let launcher = Launcher::new(&state, Leader, || {
        Ok(SwapImage {
            stores: Stores::open(
                hirsel_compiler_id::IDENTITY,
                &state,
                std::time::Duration::from_secs(86400),
            )?,
            replacement,
        })
    })
    .unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let start = |generation| {
        Request::Start(Launch {
            group: group(),
            assembly: identity.0.to_vec(),
            workdir: rig.work().to_str().unwrap().into(),
            args: vec![],
            mode: Mode::Serving(generation, serve(0, None)),
            recording: None,
        })
    };
    let (first, second) = (start(1), start(2));
    let child = serving(1);
    assert_eq!(
        rig.ask(first),
        [Event::Launched(child.clone(), Phase::Started)]
    );
    rig.until(|events| ended(events, &child));
    assert_eq!(fs::read(rig.work().join("observed")).unwrap(), digest.0);
    assert_eq!(
        rig.ask(second),
        [Event::Refused(
            serving(2),
            Refusal::Image("image: image digest".into())
        )],
    );
    assert!(!rig.work().join("incorrectly-executed").exists());
}

/// `group_one_head`, launcher half (RUNNER-SPEC §14.3): one store-holding launch per group,
/// except the one candidate that names the live serving child's gen; a repeated key starts
/// nothing; a child that opens no store is not counted, and an ended one holds nothing.
#[test]
fn group_one_head() {
    let mut rig = rig(&[SLEEP, "exit 0"]);
    let work = rig.work();
    rig.bind();
    let started = |c| vec![Event::Launched(c, Phase::Started)];
    let held = |c| vec![Event::Refused(c, Refusal::Held)];
    let first = launch(0, &work, Mode::Serving(1, serve(1, None)));
    assert_eq!(rig.ask(first.clone()), started(serving(1)));
    let second = |candidate| launch(0, &work, Mode::Serving(2, serve(2, candidate)));
    assert_eq!(rig.ask(second(None)), held(serving(2)));
    assert_eq!(rig.ask(second(Some(7))), held(serving(2)));
    assert_eq!(rig.ask(second(Some(1))), started(serving(2)));
    // A cutover has two heads at most: a second candidate is refused.
    assert_eq!(
        rig.ask(launch(0, &work, Mode::Serving(3, serve(2, Some(1))))),
        held(serving(3))
    );
    let preparing = role(Role::Prepare(attempt(9)));
    let prepare = Mode::Prepare(attempt(9), "x".into(), Vec::new());
    assert_eq!(
        rig.ask(launch(1, &work, prepare)),
        started(preparing.clone())
    );
    // The same identity again answers its phase and starts no second process.
    assert_eq!(rig.ask(first), started(serving(1)));
    assert_eq!(rig.inventory().0.len(), 3);
    rig.until(|e| ended(e, &preparing));
    rig.ask(Request::Kill(serving(1)));
    rig.ask(Request::Kill(serving(2)));
    rig.until(|e| ended(e, &serving(1)) && ended(e, &serving(2)));
    assert_eq!(
        rig.ask(launch(0, &work, Mode::Serving(4, serve(2, None)))),
        started(serving(4))
    );
    rig.ask(Request::Kill(serving(4)));
    rig.until(|e| ended(e, &serving(4)));
}

/// L46 as amended (RUNNER-SPEC §14.3 "Event order"): a serving child's end carries the
/// listener sample taken after it ended, and an `Arrived` can only follow that end. The
/// watch is level-triggered and reports a readable listener once; each inventory repeats it.
#[test]
fn end_samples_listener_before_watch() {
    // A length-prefixed WakeReport(Some(2000)) on the child's private control stream.
    let report = r#"printf "\020\000\000\000\016\000\000\000\001\000\000\000\320\007\000\000\000\000\000\000" >&4"#;
    let stopped = format!("trap '{report}; exit 0' TERM\n: > armed\nwhile :; do sleep 0.02; done");
    let clean = stopped.as_str();

    // An arrival during the drain is in the end's sample, so no Arrived follows it.
    let mut rig = rig(&[clean]);
    let work = rig.work();
    let address = rig.bind();
    rig.ask(launch(0, &work, Mode::Serving(1, serve(1, None))));
    let waiting = TcpStream::connect(address).unwrap();
    let armed = Instant::now() + Duration::from_secs(10);
    while !work.join("armed").exists() {
        assert!(Instant::now() < armed && rig.idle(Duration::from_millis(20)).is_empty());
    }
    rig.ask(Request::Stop(serving(1)));
    let end = End {
        status: Status::Code(0),
        report: Some(Some(2000)),
        readable: true,
    };
    assert_eq!(
        rig.until(|e| ended(e, &serving(1))),
        [Event::Ended(serving(1), end)]
    );
    assert!(rig.idle(Duration::from_millis(100)).is_empty());
    assert_eq!(rig.inventory().1, [group()]);
    drop(waiting);

    // With nothing waiting at the end, the sample is false and the arrival follows the end.
    let mut rig = self::rig(&[clean]);
    let work = rig.work();
    let address = rig.bind();
    rig.ask(launch(0, &work, Mode::Serving(1, serve(1, None))));
    rig.ask(Request::Stop(serving(1)));
    let events = rig.until(|e| ended(e, &serving(1)));
    assert!(matches!(
        &events[..],
        [Event::Ended(
            _,
            End {
                readable: false,
                ..
            }
        )]
    ));
    let _client = TcpStream::connect(address).unwrap();
    assert_eq!(rig.until(|e| !e.is_empty()), [Event::Arrived(group())]);
    assert!(rig.idle(Duration::from_millis(100)).is_empty());
    assert_eq!(rig.inventory().1, [group()]);
    for (script, code) in [
        (format!("{report}\nexit 1"), 1),
        (format!("{report}\n{report}\nexit 0"), 0),
        (
            format!(
                r#"{report}
printf "\001\000" >&4
exit 0"#
            ),
            0,
        ),
        (
            format!(
                r#"printf "\004\000\000\000\377\000\000\000" >&4
{report}
exit 0"#
            ),
            0,
        ),
    ] {
        let mut failed = self::rig(&[&script]);
        let work = failed.work();
        failed.bind();
        failed.ask(launch(0, &work, Mode::Serving(1, serve(1, None))));
        let events = failed.until(|events| ended(events, &serving(1)));
        assert!(events.contains(&Event::Ended(
            serving(1),
            End {
                status: Status::Code(code),
                report: None,
                readable: false,
            }
        )));
    }
}

/// Send `request` on the host's end and run the launcher until the next event arrives.
fn exchange(launcher: &mut Launcher<Scripts>, host: &mut UnixStream, request: Request) -> Event {
    write_frame(host, &request).unwrap();
    host.set_nonblocking(true).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    let mut bytes = Vec::new();
    loop {
        launcher.turn(Duration::from_millis(20)).unwrap();
        let mut chunk = [0; 4096];
        if let Ok(n) = std::io::Read::read(host, &mut chunk) {
            bytes.extend_from_slice(&chunk[..n]);
        }
        if bytes.len() >= 4 {
            let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            if bytes.len() >= 4 + size {
                return Event::decode(&bytes[4..4 + size]).unwrap();
            }
        }
        assert!(Instant::now() < end, "no answer to {request:?}");
    }
}

/// `launcher_restart_stateless`, launcher half (RUNNER-SPEC §14.5): a host restart is a new
/// session whose `Hello` inventory names the launcher's children, live or ended and not yet
/// acknowledged; a lost launcher is fenced by the launcher lock, and its successor answers
/// `Hello` with no child and binds the address again.
#[test]
fn launcher_restart_stateless() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().to_owned();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    let socket = work.join("control");
    let mut launcher = Launcher::new(&state, Leader, || Ok(images(&work, &[SINGLE]))).unwrap();
    launcher
        .listen(UnixListener::bind(&socket).unwrap())
        .unwrap();
    let connect = |launcher: &mut Launcher<Scripts>| {
        let host = UnixStream::connect(&socket).unwrap();
        launcher.turn(Duration::from_millis(20)).unwrap();
        host
    };
    let mut host = connect(&mut launcher);
    assert_eq!(
        exchange(&mut launcher, &mut host, Request::Hello),
        Event::Inventory(vec![], vec![], vec![])
    );
    let bind = Request::Bind(group(), "127.0.0.1:0".into());
    let bound = exchange(&mut launcher, &mut host, bind);
    let address = launcher.listener_addr(&group()).unwrap();
    assert_eq!(bound, Event::Bound(group(), address.to_string()));
    let start = launch(0, &work, Mode::Serving(1, serve(1, None)));
    assert_eq!(
        exchange(&mut launcher, &mut host, start),
        Event::Launched(serving(1), Phase::Started)
    );

    // The host dies: the child keeps running and the next host adopts it.
    drop(host);
    for _ in 0..5 {
        launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut host = connect(&mut launcher);
    let live = ChildState {
        child: serving(1),
        phase: Phase::Started,
        selection: Some(Selection::new(1, vec![0; 32])),
        store_accepted: false,
        answer: None,
    };
    assert_eq!(
        exchange(&mut launcher, &mut host, Request::Hello),
        Event::Inventory(vec![live], vec![], vec![])
    );

    // An end no host saw stays in the inventory until a host acknowledges it.
    write_frame(&mut host, &Request::Kill(serving(1))).unwrap();
    drop(host);
    let end = Instant::now() + Duration::from_secs(10);
    while launcher.is_child_live(&serving(1)) {
        assert!(Instant::now() < end);
        launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut host = connect(&mut launcher);
    let Event::Inventory(children, _, _) = exchange(&mut launcher, &mut host, Request::Hello)
    else {
        panic!("Hello answered with no inventory");
    };
    assert!(matches!(
        &children[..],
        [ChildState {
            child,
            phase: Phase::Exited(End { status: Status::Signal(9), report: None, .. }),
            ..
        }] if *child == serving(1)
    ));
    write_frame(&mut host, &Request::Acknowledge(serving(1))).unwrap();
    assert_eq!(
        exchange(&mut launcher, &mut host, Request::Hello),
        Event::Inventory(vec![], vec![], vec![])
    );

    // A second launcher on the same state is fenced by the lock while the first lives.
    assert!(Launcher::new(&state, Leader, || Ok(images(&work, &[SINGLE]))).is_err());
    drop(host);
    drop(launcher);
    let mut successor = Launcher::new(&state, Leader, || Ok(images(&work, &[SINGLE]))).unwrap();
    successor.handle(Request::Hello);
    successor.handle(Request::Bind(group(), address.to_string()));
    assert_eq!(
        successor.take_events(),
        [
            Event::Inventory(vec![], vec![], vec![]),
            Event::Bound(group(), address.to_string())
        ]
    );
}

include!("collection_laws.rs");

include!("child_mode_law.rs");
include!("front_law.rs");
include!("front_reattach_law.rs");
include!("telemetry_law.rs");

include!("../host/linux/cgroup_law.rs");

/// Admission over the session (launch.md "The launcher", Requests 12-16): the launcher
/// relays the request and objects to the verifier, answers the verifier's Need as
/// `Need` events, and reports the verified root; an attested root the recipe does not
/// hash to refuses before any Need; a child's end and a collection are answered while an
/// upload is half sent.
#[test]
fn session_admission() {
    use hirsel_core_driver::code_admission::ObjectKind;
    use hirsel_core_driver::test_fixtures::admission::{Fixture, limits};
    use std::sync::Arc;
    let mut rig = rig(&[SLEEP]);
    rig.bind();
    let state = rig.work().join("state");
    let objects = rig.work().join("objects");
    fs::create_dir_all(&objects).unwrap();
    let records = Arc::new(super::objects::Records::open(&objects).unwrap());
    let admission = super::Admission::open(
        hirsel_compiler_id::IDENTITY,
        &state,
        records,
        limits(),
        1 << 20,
        Default::default(),
    )
    .unwrap();
    rig.launcher.admit_with(admission).unwrap();
    let fixture = Fixture::leaf();
    let (root, _) = fixture.request();
    let admit = |a: u64, root: &[u8], deadline_ms| {
        Request::Admit(
            group(),
            attempt(a),
            Input::Attested(root.to_vec(), fixture.recipe.encode()),
            Approvals::default(),
            deadline_ms,
        )
    };
    let normal_deadline = super::admit::fixture_deadline_ms();
    rig.ask(admit(1, &[7; 32], normal_deadline));
    rig.ask(Request::AdmitEnd(attempt(1)));
    let seen = rig.until(|seen| seen.iter().any(|e| matches!(e, Event::AdmissionFailed(..))));
    assert!(
        seen.iter()
            .all(|e| matches!(e, Event::AdmissionFailed(a, _) if *a == attempt(1))),
        "a recipe that is not the attested root refuses, with no Need: {seen:?}"
    );

    for (n, expected) in [(3, "Missing("), (4, "Hash(")] {
        rig.ask(admit(n, &root.0, normal_deadline));
        let seen = rig.until(|events| events.iter().any(|e| matches!(e, Event::Need(_, _, true))));
        let keys: Vec<_> = seen
            .into_iter()
            .flat_map(|event| match event {
                Event::Need(a, keys, _) if a == attempt(n) => keys,
                other => panic!("unexpected admission event: {other:?}"),
            })
            .collect();
        let data = if n == 3 {
            vec![0] // End the object set while the verified closure is still missing.
        } else {
            let mut frames = fixture.objects(&keys);
            frames[41] ^= 1; // Change the first payload byte, keeping its declared key and length.
            frames
        };
        rig.ask(Request::AdmitData(attempt(n), data));
        rig.ask(Request::AdmitEnd(attempt(n)));
        let refused = rig.until(|events| !events.is_empty());
        assert!(
            matches!(refused.as_slice(), [Event::AdmissionFailed(a, super::session::Failure::Invalid(why))]
            if *a == attempt(n) && why.contains(expected)),
            "{refused:?}"
        );
    }

    let expires = std::time::SystemTime::now() + Duration::from_secs(3);
    let deadline_ms = u64::try_from(
        expires
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    rig.ask(admit(2, &root.0, deadline_ms));
    let seen = rig.until(|seen| seen.iter().any(|e| matches!(e, Event::Need(_, _, true))));
    let mut need = Vec::new();
    for event in seen {
        match event {
            Event::Need(a, keys, _) if a == attempt(2) => need.extend(keys),
            other => panic!("before the last Need: {other:?}"),
        }
    }
    let mut wanted: Vec<_> = fixture
        .recipe
        .groups
        .iter()
        .map(|g| (ObjectKind::Group, g.hash))
        .collect();
    for body in &fixture.recipe.bodies {
        wanted.push((ObjectKind::Body, body.body.hash));
        wanted.push((ObjectKind::Annex, body.annex.hash));
    }
    let mut asked: Vec<_> = need.iter().map(|k| (k.kind, k.hash)).collect();
    asked.sort();
    wanted.sort();
    assert_eq!(
        asked, wanted,
        "an empty store needs every object of the closure"
    );
    // A slow upload: half the objects, then a child's end and a collection go through
    // while the attempt waits for the rest.
    let objects = fixture.objects(&need);
    let (head, tail) = objects.split_at(objects.len() / 2);
    rig.ask(Request::AdmitData(attempt(2), head.to_vec()));
    let child = serving(1);
    rig.ask(launch(0, &rig.work(), Mode::Serving(1, serve(1, None))));
    rig.ask(Request::Kill(child.clone()));
    let seen = rig.until(|seen| ended(seen, &child));
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::Admitted(..) | Event::AdmissionFailed(..)))
    );
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert!(matches!(
        rig.ask(Request::Collect(vec![])).as_slice(),
        [Event::Collected(_)]
    ));
    rig.ask(Request::AdmitData(attempt(2), tail.to_vec()));
    rig.ask(Request::AdmitEnd(attempt(2)));
    let seen = rig.until(|seen| !seen.is_empty());
    match seen.as_slice() {
        [Event::Admitted(a, verified, summary, _)] => {
            assert_eq!(*a, attempt(2));
            assert_eq!(
                verified[..],
                root.0,
                "the verified root is the attested one"
            );
            assert_eq!(summary.root_limit, fixture.recipe.launch.root_limit);
        }
        other => panic!("after AdmitEnd: {other:?}"),
    }
    // Verification completed within budget, but the host did not authorize assembly
    // before the original Admit deadline.
    std::thread::sleep(
        expires
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    );
    rig.launcher.handle(Request::Assemble(attempt(2)));
    let finished =
        |event: &Event| matches!(event, Event::Assembled(..) | Event::AdmissionFailed(..));
    let late = rig.until(|events| events.iter().any(finished));
    assert!(
        matches!(
            late.iter().find(|event| finished(event)),
            Some(Event::AdmissionFailed(a, super::session::Failure::Invalid(why)))
                if *a == attempt(2) && why.contains("admission deadline passed")
        ),
        "late Assemble escaped the original Admit deadline: {late:?}"
    );
}

/// Cutover retention (RUNNER-SPEC §14.5): OLD's first answer to a cutover is kept by
/// (OLD, attempt) until `CutoverAck`, listed in the inventory, and returned to an identical
/// re-send without forwarding it again; a different command for the key is refused; an OLD
/// that ends unanswered leaves `Uncertain`, which a re-send after its end returns.
#[test]
fn cutover_reply_retained() {
    let cutover = |a: u64, digest: u8| {
        let mut id = a.to_le_bytes().to_vec();
        id.extend_from_slice(&a.to_le_bytes());
        HostCommand::Cutover(id, vec![digest], 2000, false)
    };
    let mut frame = Vec::new();
    super::session::write_frame(&mut frame, &cutover(3, 0xbb)).unwrap();
    let mut reply = Vec::new();
    super::session::write_frame(&mut reply, &HostReply::Installed(4, true)).unwrap();
    let octal: String = reply.iter().map(|b| format!("\\{b:03o}")).collect();
    let n = frame.len();
    // OLD 0 answers its first command and records every byte forwarded to it; OLD 1
    // reads its command and ends without answering.
    let answers = format!("head -c {n} <&4 > got-0\nprintf '{octal}' >&4\nexec cat <&4 >> got-0");
    let silent = format!("head -c {n} <&4 > got-1");
    let mut rig = rig(&[&answers, &silent]);
    let work = rig.work();
    rig.bind();
    let old = serving(1);
    assert_eq!(
        rig.ask(launch(0, &work, Mode::Serving(1, serve(1, None)))),
        [Event::Launched(old.clone(), Phase::Started)]
    );
    let send = |c: &Child, a: u64, d: u8| Request::Command(c.clone(), cutover(a, d));
    let decided = Event::CutoverResult(old.clone(), attempt(3), HostReply::Installed(4, true));
    rig.ask(send(&old, 3, 0xbb));
    let seen = rig.until(|seen| !seen.is_empty());
    assert_eq!(seen, [decided.clone()]);

    let held = |rig: &mut Rig| match rig.ask(Request::Hello).as_slice() {
        [Event::Inventory(_, _, cutovers)] => cutovers.clone(),
        other => panic!("Hello answered {other:?}"),
    };
    assert_eq!(
        held(&mut rig),
        [(old.clone(), attempt(3))],
        "a new session still holds it"
    );
    assert_eq!(
        rig.ask(send(&old, 3, 0xbb)),
        [decided],
        "a re-send returns the kept reply"
    );
    assert!(matches!(
        rig.ask(send(&old, 3, 0xcc)).as_slice(),
        [Event::Placed(c, HostReply::Refused(_))] if *c == old
    ));
    rig.idle(Duration::from_millis(200));
    assert_eq!(
        fs::read(work.join("got-0")).unwrap(),
        frame,
        "OLD saw the cutover exactly once"
    );
    assert!(
        rig.ask(Request::CutoverAck(old.clone(), attempt(3)))
            .is_empty()
    );
    assert!(held(&mut rig).is_empty(), "the acknowledgement drops it");

    rig.ask(Request::Kill(old.clone()));
    rig.until(|seen| ended(seen, &old));
    rig.ask(Request::Acknowledge(old.clone()));
    let silent_old = serving(2);
    rig.ask(launch(1, &work, Mode::Serving(2, serve(2, None))));
    rig.ask(send(&silent_old, 4, 0xbb));
    let seen = rig.until(|seen| ended(seen, &silent_old));
    let uncertain = Event::CutoverResult(silent_old.clone(), attempt(4), HostReply::Uncertain);
    assert!(seen.contains(&uncertain), "{seen:?}");
    assert_eq!(rig.ask(send(&silent_old, 4, 0xbb)), [uncertain]);
}

/// Run `script` as the platform host with an operator listener and published bounds.
fn hosted(rig: &mut Rig, script: &str) -> PathBuf {
    let work = rig.work();
    let program = work.join("host");
    fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let state = work.join("state");
    super::admit::write_envelope(&state, &super::limits(), Default::default()).unwrap();
    let operator = super::bind_control(&work.join("operator.sock")).unwrap();
    rig.launcher.bootstrap = Some(Bootstrap::new(
        program,
        vec![],
        state,
        operator,
        Default::default(),
        None,
    ));
    work
}

/// Only the host's own process holds the control session: another process of the same
/// user that connects to launcher.sock is closed, so it can neither take over the session
/// nor end the host's (launch.md "The operator socket").
#[test]
fn control_peer_is_the_host() {
    let mut rig = rig(&[]);
    let socket = rig.work().join("launcher.sock");
    rig.launcher
        .listen(super::bind_control(&socket).unwrap())
        .unwrap();
    hosted(&mut rig, "exec sleep 30");
    rig.idle(Duration::from_millis(50));
    assert!(rig.launcher.bootstrap.as_ref().unwrap().pid().is_some());
    let _foreign = UnixStream::connect(&socket).unwrap();
    rig.idle(Duration::from_millis(50));
    assert!(
        !rig.launcher.has_session(),
        "a process that is not the host was admitted to the control session"
    );
}

/// The host is started again after exit 75 at once, then after 1 s, 2 s ...; never after
/// 74 (the catalog is unreadable) or 64 (usage), whose status the launcher ends with.
#[test]
fn host_restart_wired() {
    let mut rig = rig(&[]);
    let work = hosted(&mut rig, "echo x >> ../starts\nexit 75");
    rig.idle(Duration::from_millis(2500));
    let starts = fs::read_to_string(work.join("starts"))
        .unwrap()
        .lines()
        .count();
    assert_eq!(starts, 3, "starts at 0 s, 0 s and 1 s within 2.5 s");

    let mut rig = self::rig(&[]);
    let work = hosted(&mut rig, "echo x >> ../starts\nexit 74");
    rig.idle(Duration::from_secs(2));
    let starts = fs::read_to_string(work.join("starts"))
        .unwrap()
        .lines()
        .count();
    assert_eq!(starts, 1, "a host that ended 74 was started again");
    assert_eq!(rig.launcher.bootstrap.as_ref().unwrap().stopped(), Some(74));
}

/// RUNNER-SPEC §14.5 "Removing a group", step 4: `DeleteStore` removes the whole store
/// directory and answers `StoreDeleted` only then, and a store already gone (a deletion the
/// last launcher finished unanswered) is answered the same.
#[test]
fn delete_store_answers_when_gone() {
    let mut rig = rig(&[]);
    let store = rig.work().join("store");
    std::fs::create_dir_all(store.join("log")).unwrap();
    std::fs::write(store.join("log/0"), b"x").unwrap();
    let path = store.to_str().unwrap().to_owned();
    let deleted = [Event::StoreDeleted("g".into())];
    for _ in 0..2 {
        rig.ask(Request::DeleteStore("g".into(), path.clone()));
        assert_eq!(rig.until(|e| !e.is_empty()), deleted);
        assert!(!store.exists());
    }
}
include!("pack_host_law.rs");
