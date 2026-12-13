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

const LAW: &str =
    "launcher::pack_host::retirement_law::packed_retirement_reserves_headroom_before_runner_stage";
const CHILD: &str = "HIRSEL_PACK_HOST_RETIREMENT_LAW";
const N_PLACE: u64 = 16 << 20;

#[test]
fn warm_binding_publication_fits_the_default_retirement_budget() {
    const OUTGOING_BYTES: usize = 225_954_368;
    let outgoing = binding_module(Some(OUTGOING_BYTES));
    let replacement = binding_module(None);
    let outgoing_digest = hirsel_mod::digest(&outgoing);
    let replacement_digest = hirsel_mod::digest(&replacement);

    for override_bytes in [None, Some(64 << 20), Some(0)] {
        use crate::launch_settings::{Assignments, HostPolicy, MODULE_RETIRED};
        let mut settings = Assignments::default();
        if let Some(bytes) = override_bytes {
            settings
                .insert(&format!("{}={bytes}", MODULE_RETIRED.key))
                .unwrap();
        }
        let policy = HostPolicy::resolve(&mut settings, None).unwrap();
        settings.finish().unwrap();
        let installer = hirsel_code::ServingInstaller::new(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PROVIDER,
            BAND_BYTES,
            INSTALLED_BYTES,
            policy.retired_code_bytes,
        ))
        .unwrap();
        let loader = installer.loader();
        let first = installer.install(&outgoing, outgoing_digest).unwrap();
        assert_eq!(loader.installed(), OUTGOING_BYTES as u64);
        let first = first.bindings(&outgoing).unwrap().unwrap();
        let slot = hirsel_code::BindingSlot::new(loader);
        let serving = slot.stage(0, &first).unwrap().publish().unwrap();
        let next = installer.install(&replacement, replacement_digest).unwrap();
        let next = next.bindings(&replacement).unwrap().unwrap();
        let staged = slot.stage(serving.version(), &next);
        if override_bytes.is_none() {
            let published = staged.unwrap().publish().unwrap();
            assert_eq!(published.version(), serving.version() + 1);
            assert_eq!(loader.retired(), OUTGOING_BYTES as u64);
        } else {
            assert!(matches!(staged, Err(hirsel_code::Stop::Capacity)));
            assert_eq!(loader.retired(), 0);
            slot.stage(serving.version(), &first).unwrap();
        }
    }
}

fn binding_module(image_bytes: Option<usize>) -> Vec<u8> {
    use hirsel_mod::{BindingTable, Entry, EntryRole, Header, Image, Span};

    let mut identity = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
    identity.extend_from_slice(b"retirement@1/main/register()");
    let revision_offset = (hirsel_mod::DESCRIPTOR + identity.len()).next_multiple_of(8);
    let mut data = vec![0; revision_offset + 8];
    data[8..16].copy_from_slice(&(identity.len() as u64).to_le_bytes());
    data[16..24].copy_from_slice(&(revision_offset as u64).to_le_bytes());
    data[hirsel_mod::DESCRIPTOR..hirsel_mod::DESCRIPTOR + identity.len()]
        .copy_from_slice(&identity);
    let mut image = Image {
        header: Header {
            target: hirsel_code::TARGET,
            backend: hirsel_mod::Backend::Cranelift,
            density: hirsel_mod::Density::Edit,
            abi: hirsel_mod::abi(),
            compiler: ContentHash::default(),
            coreir: ContentHash::default(),
            policy: 0,
            text_align: 64,
            data_align: 64,
        },
        text: Vec::new(),
        data,
        imports: vec![],
        text_fixups: vec![],
        data_fixups: vec![],
        entries: vec![Entry {
            role: EntryRole::Activation,
            identity: ContentHash::default(),
            signature: ContentHash::default(),
            text: 0,
            descriptor: hirsel_mod::SLOTS as u32,
            waits: false,
        }],
        spans: vec![Span {
            start: 0,
            length: 4,
        }],
        names: vec![hirsel_mod::ACTIVATOR.into()],
        cfi: vec![],
        sites: vec![],
    };
    image
        .append_bindings(
            &mut [],
            BindingTable {
                fact: 0,
                key: 0,
                release: 0,
                handoff: None,
                schema: None,
                size: 8,
                align: 8,
            },
        )
        .unwrap();
    let text_bytes = image_bytes.map_or(4, |bytes| bytes - hirsel_mod::SLOTS - image.data.len());
    image.text.resize(text_bytes, 0);
    image.encode()
}

#[test]
fn packed_retirement_reserves_headroom_before_runner_stage() {
    let install = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    if let Some(work) = std::env::var_os(CHILD) {
        switch(&install, Path::new(&work));
        return;
    }
    let work = tempfile::tempdir().unwrap();
    for case in ["bounded", "zero"] {
        let directory = work.path().join(case);
        fs::create_dir(&directory).unwrap();
        let harness = directory.join("law");
        fs::copy(std::env::current_exe().unwrap(), &harness).unwrap();
        for entry in ["hirsel-core-toolchain.json", "core-packages"] {
            symlink(install.join(entry), directory.join(entry)).unwrap();
        }
        let output = Command::new(harness)
            .args(["--exact", LAW, "--nocapture"])
            .env(CHILD, &directory)
            .env("HIRSEL_PLACE_TEST_INSTALL", &install)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{case}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

struct Release {
    code: PathBuf,
    root: hirsel_core_ir::release_recipe::ObjectRef,
    module: PathBuf,
    digest: [u8; 32],
    revision: [u8; 32],
    target: String,
    bytes: u64,
}

fn build_release(work: &Path, compiler: &Path, name: &str) {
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
            .arg(work.join(name))
            .arg("-o")
            .arg(work.join(format!("{name}.mod"))),
        work,
    );
}

fn release(work: &Path, name: &str) -> Release {
    let code = work.join(name);
    let module = work.join(format!("{name}.mod"));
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
    let bytes = fs::read(&module).unwrap();
    let image = hirsel_mod::Module::parse(&bytes).unwrap();
    Release {
        code,
        root,
        digest: hirsel_mod::digest(&bytes).0,
        bytes: (image.text().len() + image.data().len()) as u64,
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
    host.orders(
        runtime,
        orders,
        &super::super::session::PoolId::Static("apps".into()),
    )
    .unwrap();
}

pub(super) fn notice(stream: &mut UnixStream) -> Notice {
    Notice::decode(&read_message(stream).unwrap().0).unwrap()
}

pub(super) fn reply(stream: &mut UnixStream) -> HostReply {
    loop {
        let reply = HostReply::decode(&read_message(stream).unwrap().0).unwrap();
        if !matches!(
            reply,
            HostReply::WriteAck(_) | HostReply::WakeReport(_) | HostReply::MailboxDepth(..)
        ) {
            return reply;
        }
    }
}

fn build_fixture(install: &Path, work: &Path) {
    let compiler = install.join("hirsel");
    run(
        Command::new(&compiler)
            .current_dir(work)
            .args(["new", "app", "--place"]),
        work,
    );
    run(
        Command::new(&compiler)
            .current_dir(work.join("app"))
            .args(["lock", "."]),
        work,
    );
    let source = work.join("app/main.hirsel");
    let text = fs::read_to_string(&source).unwrap();
    assert_eq!(text.matches("owner: \"local\"").count(), 1);
    for (name, owner) in [("first", "local"), ("next", "edited"), ("later", "later")] {
        fs::write(
            &source,
            text.replace("owner: \"local\"", &format!("owner: \"{owner}\"")),
        )
        .unwrap();
        build_release(work, &compiler, name);
    }
}

fn switch(install: &Path, work: &Path) {
    let zero = work.ends_with("zero");
    let fixture = work.with_file_name("bounded");
    if !zero {
        build_fixture(install, &fixture);
    }
    let first = release(&fixture, "first");
    let next = release(&fixture, "next");
    let later = release(&fixture, "later");
    assert_ne!(first.revision, next.revision);
    assert_ne!(later.revision, first.revision);
    assert_ne!(later.revision, next.revision);
    let limit = if zero {
        0
    } else {
        let limit = first.bytes.max(next.bytes).max(later.bytes);
        assert!(first.bytes * 2 > limit);
        assert!(first.bytes + next.bytes > limit);
        limit
    };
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
            generation: [0; 32],
            place: None,
            seat: None,
            memory: None,
            net_allowances: None,
            core_allowances: None,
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
    HostPool::scope(2, POOL_BYTES, move |pool| {
        let installer = start_installer(limit).unwrap();
        let mut host = Host {
            compiler: hirsel_compiler_id::IDENTITY,
            pool,
            workspace: super::WorkspacePool::new(super::WorkspaceSettings::DEFAULT),
            installer,
            board: Arc::new(Mutex::new(Board::new(notices).unwrap())),
            places: BTreeMap::new(),
            admitted: AdmittedCache::default(),
        };
        let group_dir = |name| {
            let path = work.join(name);
            fs::create_dir_all(path.join("web")).unwrap();
            fs::File::open(path).unwrap()
        };
        let group = group_dir("place");
        let stderr = null().unwrap();
        ContainedWorker::scope(|runtime| {
            let other = Child {
                group: super::super::session::Group {
                    name: "other".into(),
                    ..child.group.clone()
                },
                role: child.role,
            };
            let mut other_start = start.clone();
            other_start.launch.group = other.group.clone();
            let other_scratch = tempfile::tempdir().unwrap();
            other_start.scratch = other_scratch.path().to_owned();
            let (other_control, mut other_head) = UnixStream::pair().unwrap();
            let (other_front, mut other_ingress) = UnixStream::pair().unwrap();
            other_head.set_read_timeout(Some(wait)).unwrap();
            other_ingress.set_read_timeout(Some(wait)).unwrap();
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
            assert_eq!(notice(&mut launcher), Notice::Started(child.clone()));
            let HostReply::Opened(ready) = reply(&mut head) else {
                panic!("the starter did not open its Store");
            };
            let send = |head: &mut UnixStream, command: HostCommand| {
                write_message(head, &command.encode(), &[]).unwrap()
            };
            send(&mut head, HostCommand::StoreAccepted);
            let mut predecessor = ready.read[20..52].to_vec();
            let stage = |child: &Child, release: &Release| {
                Order::Stage(Box::new(Stage {
                    generation: [0; 32],
                    child: child.clone(),
                    code: release.code.clone(),
                    root: release.root,
                    decoded_bytes: decoded_limit,
                    module: release.module.clone(),
                    digest: release.digest,
                    n_place: N_PLACE,
                }))
            };

            let Order::Stage(mut changed) = stage(&child, &next) else {
                unreachable!()
            };
            changed.generation = [1; 32];
            order(&mut host, runtime, Order::Stage(changed), &[]);
            assert_eq!(
                notice(&mut launcher),
                Notice::Unstaged(child.clone(), Unstaged::Grants)
            );

            let route = status_route(&mut ingress);
            let capacity = |child: &Child| {
                Notice::Unstaged(
                    child.clone(),
                    Unstaged::Failed("stage: Capacity (host.compiler.retired_code_bytes)".into()),
                )
            };
            if zero {
                order(&mut host, runtime, stage(&child, &next), &[]);
                assert_eq!(notice(&mut launcher), capacity(&child));
                check_status(&mut ingress, route, 1, &ready.release);
                order(&mut host, runtime, stage(&child, &first), &[]);
                assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
                order(&mut host, runtime, Order::Abandon(child.clone()), &[]);
                order(&mut host, runtime, Order::Stop(child.clone()), &[]);
                assert_eq!(notice(&mut launcher), Notice::Ended(child, Status::Code(0)));
                return;
            }

            let other_group = group_dir("other-place");
            order(
                &mut host,
                runtime,
                Order::Start(Box::new(other_start)),
                &[
                    other_control.as_raw_fd(),
                    other_front.as_raw_fd(),
                    other_group.as_raw_fd(),
                    stderr.as_raw_fd(),
                ],
            );
            drop(other_control);
            drop(other_front);
            assert_eq!(notice(&mut launcher), Notice::Started(other.clone()));
            let opened = reply(&mut other_head);
            let HostReply::Opened(other_ready) = opened else {
                panic!("the second Place did not open its Store: {opened:?}");
            };
            send(&mut other_head, HostCommand::StoreAccepted);
            let other_route = status_route(&mut other_ingress);
            order(&mut host, runtime, stage(&child, &next), &[]);
            assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
            check_status(&mut ingress, route, 1, &ready.release);
            order(&mut host, runtime, stage(&other, &next), &[]);
            assert_eq!(notice(&mut launcher), capacity(&other));
            check_status(&mut other_ingress, other_route, 1, &other_ready.release);
            order(&mut host, runtime, Order::Abandon(child.clone()), &[]);
            order(&mut host, runtime, stage(&other, &next), &[]);
            assert_eq!(notice(&mut launcher), Notice::Staged(other.clone()));
            order(&mut host, runtime, Order::Abandon(other.clone()), &[]);
            order(&mut host, runtime, Order::Publish(child.clone()), &[]);
            assert_eq!(
                notice(&mut launcher),
                Notice::Unstaged(
                    child.clone(),
                    Unstaged::Failed("no replacement is staged".into())
                )
            );
            check_status(&mut ingress, route, 2, &ready.release);

            for (switch, (release, draining)) in [(&next, 1), (&later, 3)].into_iter().enumerate() {
                let activation = ready.version + switch as u64;
                let request = |predecessor| HostCommand::Stage {
                    generation: [0; 32],
                    revision: release.revision.to_vec(),
                    digest: release.digest.to_vec(),
                    target: release.target.clone(),
                    store: (ready.store_hi, ready.store_lo),
                    activation,
                    predecessor,
                    max_pause_ms: 10_000,
                };
                if switch == 1 {
                    order(&mut host, runtime, stage(&child, release), &[]);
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
                order(&mut host, runtime, stage(&child, release), &[]);
                assert_eq!(notice(&mut launcher), Notice::Staged(child.clone()));
                send(&mut head, request(predecessor.clone()));
                let staged = reply(&mut head);
                let HostReply::Staged(installed, describe) = staged else {
                    panic!("Runner did not stage switch {switch}: {staged:?}");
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

                if switch == 1 {
                    assert_eq!(installer.loader().retired(), next.bytes);
                    order(&mut host, runtime, stage(&other, &later), &[]);
                    assert_eq!(notice(&mut launcher), capacity(&other));
                    check_status(&mut other_ingress, other_route, 2, &other_ready.release);
                }

                order(&mut host, runtime, stage(&child, release), &[]);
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
            assert_eq!(installer.loader().retired(), 0);
            order(&mut host, runtime, stage(&other, &later), &[]);
            assert_eq!(notice(&mut launcher), Notice::Staged(other.clone()));
            send(
                &mut other_head,
                HostCommand::Stage {
                    generation: [0; 32],
                    revision: later.revision.to_vec(),
                    digest: later.digest.to_vec(),
                    target: later.target.clone(),
                    store: (other_ready.store_hi, other_ready.store_lo),
                    activation: other_ready.version,
                    predecessor: other_ready.read[20..52].to_vec(),
                    max_pause_ms: 10_000,
                },
            );
            assert!(matches!(reply(&mut other_head), HostReply::Staged(..)));
            order(&mut host, runtime, Order::Publish(other.clone()), &[]);
            assert_eq!(notice(&mut launcher), Notice::Published(other.clone()));
            send(&mut other_head, HostCommand::Published);
            answer_cut(&mut other_ingress);
            assert_eq!(reply(&mut other_head), HostReply::Published);
            order(&mut host, runtime, Order::Stop(other.clone()), &[]);
            assert_eq!(notice(&mut launcher), Notice::Ended(other, Status::Code(0)));
            order(&mut host, runtime, Order::Stop(child.clone()), &[]);
            assert_eq!(notice(&mut launcher), Notice::Ended(child, Status::Code(0)));
        })
        .unwrap();
    })
    .unwrap();
}
