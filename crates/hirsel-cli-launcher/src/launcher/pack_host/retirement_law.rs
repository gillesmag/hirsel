use super::super::session::{HostCommand, HostReply, InstallRefusal, Role, tests::serve_fixture};
use super::open_place_law::{answer_cut, check_status, status_route};
use super::*;
use std::fs;
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const LAW: &str = "launcher::laws::assembly_with_a_place_module_is_served_by_the_pack_host";
const CHILD: &str = "HIRSEL_PACK_HOST_RETIREMENT_LAW";
const N_PLACE: u64 = 16 << 20;

/// A separate process owns the native pool and discovers the same prepared
/// libraries as the compiler that built the starter and its replacement.
pub(in crate::launcher) fn exercise() -> bool {
    let install = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    if let Some(work) = std::env::var_os(CHILD) {
        switch(&install, Path::new(&work));
        return true;
    }
    let work = tempfile::tempdir().unwrap();
    let harness = work.path().join("law");
    fs::copy(std::env::current_exe().unwrap(), &harness).unwrap();
    for entry in ["hirsel-core-toolchain.json", "core-packages"] {
        symlink(install.join(entry), work.path().join(entry)).unwrap();
    }
    let output = Command::new(harness)
        .args(["--exact", LAW, "--nocapture"])
        .env(CHILD, work.path())
        .env("HIRSEL_PLACE_TEST_INSTALL", install)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

struct Release {
    code: PathBuf,
    root: hirsel_core_ir::release_recipe::ObjectRef,
    module: PathBuf,
    digest: [u8; 32],
    revision: [u8; 32],
    target: String,
}

fn release(work: &Path, compiler: &Path, name: &str) -> Release {
    let code = work.join(name);
    let module = work.join(format!("{name}.mod"));
    run(
        Command::new(compiler)
            .current_dir(work)
            .args([
                "build",
                "app",
                "--locked",
                "--backend",
                "cranelift",
                "--emit",
                "module",
                "--code-store",
            ])
            .arg(&code)
            .arg("-o")
            .arg(&module),
        work,
    );
    let mut recipes = fs::read_dir(code.join("recipes")).unwrap();
    let root = recipes.next().unwrap().unwrap().file_name();
    assert!(recipes.next().is_none());
    let root =
        hirsel_core_driver::native::recipe_build::parse_root(root.to_str().unwrap()).unwrap();
    let root = hirsel_core_ir::release_recipe::ObjectRef {
        hash: root,
        len: hirsel_core_driver::code_store::CodeStore::new(&code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, root)
            .unwrap()
            .len(),
    };
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let (release, plan) = admit_packed(
        hirsel_compiler_id::IDENTITY,
        &code,
        root,
        decoded_limit,
        None,
    )
    .unwrap();
    let recipe = release.serving_recipe().unwrap().unwrap();
    Release {
        code,
        root,
        digest: hirsel_mod::digest(&fs::read(&module).unwrap()).0,
        module,
        revision: recipe.factory.revision.0,
        target: plan.target,
    }
}

fn run(command: &mut Command, work: &Path) {
    let output = command
        .env("XDG_CACHE_HOME", work.join("cache"))
        .env("XDG_DATA_HOME", work.join("data"))
        .env("HIRSEL_JOBS", "1")
        .env("HIRSEL_MEMORY_LIMIT", "2G")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn order(
    host: &mut Host<'_>,
    runtime: &mut ContainedWorker,
    order: Order,
    rights: &[RawFd],
) {
    let (mut launcher, orders) = UnixStream::pair().unwrap();
    write_message(&mut launcher, &order.encode(), rights).unwrap();
    launcher.shutdown(Shutdown::Write).unwrap();
    host.orders(runtime, orders, "apps").unwrap();
}

pub(super) fn notice(stream: &mut UnixStream) -> Notice {
    Notice::decode(&read_message(stream).unwrap().0).unwrap()
}

pub(super) fn reply(stream: &mut UnixStream) -> HostReply {
    loop {
        let reply = HostReply::decode(&read_message(stream).unwrap().0).unwrap();
        if !matches!(reply, HostReply::WriteAck(_) | HostReply::WakeReport(_)) {
            return reply;
        }
    }
}

fn switch(install: &Path, work: &Path) {
    let compiler = install.join("hirsel");
    run(
        Command::new(&compiler)
            .current_dir(work)
            .args(["new", "app", "--place"]),
        work,
    );
    let first = release(work, &compiler, "first");
    let source = work.join("app/main.hirsel");
    let text = fs::read_to_string(&source).unwrap();
    assert_eq!(text.matches("owner: \"local\"").count(), 1);
    fs::write(
        &source,
        text.replace("owner: \"local\"", "owner: \"edited\""),
    )
    .unwrap();
    let next = release(work, &compiler, "next");
    assert_ne!(first.revision, next.revision);
    fs::write(
        &source,
        text.replace("owner: \"local\"", "owner: \"later\""),
    )
    .unwrap();
    let later = release(work, &compiler, "later");
    assert_ne!(later.revision, first.revision);
    assert_ne!(later.revision, next.revision);
    let scratch = tempfile::tempdir().unwrap();
    let (control, mut head) = UnixStream::pair().unwrap();
    let (front, mut ingress) = UnixStream::pair().unwrap();
    let (notices, mut launcher) = UnixStream::pair().unwrap();
    let wait = Duration::from_secs(120);
    head.set_read_timeout(Some(wait)).unwrap();
    ingress.set_read_timeout(Some(wait)).unwrap();
    launcher.set_read_timeout(Some(wait)).unwrap();
    let child = Child {
        group: super::super::laws::group(),
        role: Role::Serving(1),
    };
    // Dev keeps its head resident while the pack host admits a replacement.
    let mut serve = serve_fixture(0, None);
    serve.room = crate::launcher::session::ServingRoom::OwnerPool("apps".into());
    serve.idle = 0;
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let start = Start {
        launch: Launch {
            group: child.group.clone(),
            assembly: first.digest.to_vec(),
            args: vec!["--origin".into(), "http://127.0.0.1:1".into()],
            mode: Mode::Serving(1, serve),
            recording: None,
            assets: None,
            place: None,
            seat: None,
            memory: None,
        },
        code: first.code.clone(),
        root: first.root,
        decoded_bytes: decoded_limit,
        module: first.module.clone(),
        digest: first.digest,
        n_place: N_PLACE,
        scratch: scratch.path().to_owned(),
        places: false,
        journal: false,
        entry_rights: false,
        resolver: None,
        assets: false,
        store: false,
    };
    HostPool::scope(2, POOL_BYTES, |pool| {
        let installer = hirsel_pack::start_serving(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PROVIDER,
            BAND_BYTES,
            INSTALLED_BYTES,
            RETIRED_BYTES,
        ))
        .unwrap();
        let mut host = Host {
            compiler: hirsel_compiler_id::IDENTITY,
            pool,
            workspace: super::WorkspacePool::new(super::WorkspaceSettings::DEFAULT),
            installer,
            board: Arc::new(Mutex::new(Board::new(notices).unwrap())),
            places: BTreeMap::new(),
            admitted: None,
        };
        let group = fs::File::open(work.join("app")).unwrap();
        let stderr = null().unwrap();
        ContainedWorker::scope(|runtime| {
            order(
                &mut host,
                runtime,
                Order::Start(Box::new(start)),
                &[
                    control.as_raw_fd(),
                    front.as_raw_fd(),
                    group.as_raw_fd(),
                    stderr.as_raw_fd(),
                ],
            );
            drop(control);
            drop(front);
            drop(group);
            drop(stderr);
            assert_eq!(notice(&mut launcher), Notice::Started(child.clone()));
            let HostReply::Opened(ready) = reply(&mut head) else {
                panic!("the starter did not open its Store");
            };
            let send = |head: &mut UnixStream, command: HostCommand| {
                write_message(head, &command.encode(), &[]).unwrap()
            };
            send(&mut head, HostCommand::StoreAccepted);
            let mut predecessor = ready.read[20..52].to_vec();
            let stage = |release: &Release| {
                Order::Stage(Box::new(Stage {
                    child: child.clone(),
                    code: release.code.clone(),
                    root: release.root,
                    decoded_bytes: decoded_limit,
                    module: release.module.clone(),
                    digest: release.digest,
                    n_place: N_PLACE,
                }))
            };

            let route = status_route(&mut ingress);
            order(&mut host, runtime, stage(&next), &[]);
            assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
            check_status(&mut ingress, route, 1, &ready.release);
            order(&mut host, runtime, Order::Abandon(child.clone()), &[]);
            order(&mut host, runtime, Order::Publish(child.clone()), &[]);
            assert_eq!(
                notice(&mut launcher),
                Notice::Unstaged(
                    child.clone(),
                    Unstaged::Failed("no replacement is staged".into())
                )
            );
            check_status(&mut ingress, route, 2, &ready.release);

            // Handle 1 is the starter. The abandoned stage takes handle 2, so the
            // first published replacement has handle 3.
            for (switch, (release, draining)) in [(&next, 1), (&later, 3)].into_iter().enumerate() {
                let activation = ready.version + switch as u64;
                let request = |predecessor| HostCommand::Stage {
                    revision: release.revision.to_vec(),
                    digest: release.digest.to_vec(),
                    target: release.target.clone(),
                    store: (ready.store_hi, ready.store_lo),
                    activation,
                    predecessor,
                    max_pause_ms: 10_000,
                };
                if switch == 1 {
                    // Discover the new binding through Runner's stale-predecessor refusal.
                    order(&mut host, runtime, stage(release), &[]);
                    assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
                    send(&mut head, request(predecessor));
                    let HostReply::InstallRefused(InstallRefusal::Predecessor(bound)) =
                        reply(&mut head)
                    else {
                        panic!("the first switch did not change the Store's binding");
                    };
                    predecessor = bound;
                    order(&mut host, runtime, Order::Abandon(child.clone()), &[]);
                }
                order(&mut host, runtime, stage(release), &[]);
                assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
                send(&mut head, request(predecessor.clone()));
                let HostReply::Staged(installed, describe) = reply(&mut head) else {
                    panic!("the candidate was not staged");
                };
                assert_eq!(installed, activation + 1);
                let describe = hirsel_sdk::Describe::read(&describe).unwrap();
                assert_eq!(describe.digest, release.digest);
                assert_eq!(describe.revision, release.revision);
                order(&mut host, runtime, Order::Publish(child.clone()), &[]);
                assert_eq!(notice(&mut launcher), Notice::Published(child.clone()));
                if switch == 0 {
                    assert_eq!(
                        installer.loader().retired(),
                        0,
                        "the running factory's image must remain installed"
                    );
                }

                // Until Published reaches Runner it still owns the old generation.
                order(&mut host, runtime, stage(release), &[]);
                assert_eq!(
                    notice(&mut launcher),
                    Notice::Unstaged(child.clone(), Unstaged::Draining(draining)),
                );
                let held = &host.places[&child];
                assert_eq!(held.published.len(), switch + 1);
                let retired = |held: &Held| {
                    if switch == 0 {
                        held.root.retired()
                    } else {
                        held.published[0].retired()
                    }
                };
                assert!(!retired(held));
                send(&mut head, HostCommand::Published);
                answer_cut(&mut ingress);
                assert_eq!(reply(&mut head), HostReply::Published);
                let deadline = Instant::now() + wait;
                while !retired(&host.places[&child]) {
                    assert!(
                        Instant::now() < deadline,
                        "Runner still owns predecessor {switch}"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                // The next order visits each Place before it runs, even without a candidate.
                order(&mut host, runtime, Order::Abandon(child.clone()), &[]);
                let held = &host.places[&child];
                assert!(
                    !held.root.retired(),
                    "the released root table remained held"
                );
                assert_eq!(
                    held.published.len(),
                    1,
                    "a released replacement remained held"
                );
                assert_eq!(held.published[0].version(), (switch + 2) as u64);
            }
            order(&mut host, runtime, Order::Stop(child.clone()), &[]);
            assert_eq!(notice(&mut launcher), Notice::Ended(child, Status::Code(0)));
        })
        .unwrap();
    })
    .unwrap();
}
