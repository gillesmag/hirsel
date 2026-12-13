//! The generated starter served from its Place module in a pool Execution, and
//! switched to an edited release by its resident Runner (packing.md, "The host
//! asks the resident Runner for the switch with two frames").
use super::*;
use hirsel_pack::packed_place::{
    HeadCheckout, PackedError, PackedImage, PackedPlace, PackedSlot, serving_launch,
};
use hirsel_rt_host::entry::{ExecutionGrants, ExecutionScope, ServingScope};
use hirsel_rt_kernel::run_stop::ContainedWorker;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// The starter's `PLACE_BYTES`.
const N_PLACE: u64 = 16 << 20;
const PAUSE_MS: u64 = 10_000;

struct Release {
    plan: hirsel_core_net::LaunchPlan,
    recipe: hirsel_mod::ServingRecipe,
    image: PackedImage,
    digest: [u8; 32],
}

/// Admits the one release in `code` and installs its module, as a pack host does
/// under the installation the release was built against.
fn admitted(installer: &hirsel_code::ServingInstaller, code: &Path, module: &Path) -> Release {
    use hirsel_core_driver::code_admission::{
        NativeSemantics, admit_local_installed, limits::local_admission_limits,
    };
    use hirsel_core_driver::{Link, NativeOptions};
    let roots: Vec<_> = std::fs::read_dir(code.join("recipes"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let [root] = roots.as_slice() else {
        panic!("{}: one Serve recipe", code.display());
    };
    let root =
        hirsel_core_driver::native::recipe_build::parse_root(root.to_str().unwrap()).unwrap();
    let installed =
        hirsel_core_driver::installation::Installed::at(&input("HIRSEL_PREPARED_INSTALL"))
            .unwrap()
            .unwrap();
    let release = admit_local_installed(
        hirsel_compiler_id::IDENTITY,
        &hirsel_core_driver::code_store::CodeStore::new(code),
        root,
        &local_admission_limits(),
        &NativeSemantics,
        &installed,
    )
    .unwrap();
    let plan = release
        .launch_plan(&NativeOptions::development(
            hirsel_compiler_id::IDENTITY,
            String::new(),
            PathBuf::new(),
            Link::Driver(PathBuf::new()),
            PathBuf::new(),
            PathBuf::new(),
        ))
        .unwrap();
    assert_eq!(
        release.serving_executor(&plan),
        hirsel_core_driver::native::recipe_build::ServingExecutor::Packed,
        "the starter serves in a pack host"
    );
    let recipe = release.serving_recipe().unwrap().unwrap();
    let bytes = std::fs::read(module).unwrap();
    let module_image = Module::parse(&bytes).unwrap();
    assert!(
        module_image
            .binding_table()
            .unwrap()
            .unwrap()
            .handoff
            .is_some()
    );
    assert!(!Mask::PROVIDER.admits(Class::Launch));
    for row in module_image.imports() {
        assert!(
            Mask::PROVIDER.admits_row(row, true),
            "starter imports {}",
            ROWS[row as usize].0
        );
    }
    let digest = hirsel_mod::digest(&bytes);
    let image = PackedImage::open(installer, &recipe, &bytes, digest)
        .unwrap_or_else(|refusal| panic!("{}: {refusal:?}", module.display()));
    Release {
        plan,
        recipe,
        image,
        digest: digest.0,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    /// The staged activation and its Describe's image digest and revision.
    Staged(u64, Described),
    InstallRefused(u32, Vec<u8>),
    Refused(String),
    /// The session task took the published generation's allocator and site lookup.
    Published,
    Other(u32),
}

struct Host(UnixStream);

impl Host {
    fn frame(&mut self) -> Vec<u8> {
        let mut size = [0; 4];
        self.0.read_exact(&mut size).expect("the Place's answer");
        let mut body = vec![0; u32::from_le_bytes(size) as usize];
        self.0.read_exact(&mut body).unwrap();
        body
    }

    fn send(&mut self, body: &[u8]) {
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(body);
        self.0.write_all(&frame).unwrap();
    }

    /// The Place's next answer, past write, wake and mailbox reports.
    fn answer(&mut self) -> Reply {
        loop {
            let frame = self.frame();
            let mut r = Words(&frame);
            return match r.u32() {
                9 | 14 => continue,
                31 => {
                    let (_wall_ms, _depth) = (r.u64(), r.u64());
                    assert!(r.0.is_empty(), "trailing PlaceMailboxDepth bytes");
                    continue;
                }
                17 => Reply::Staged(r.u64(), described(&r.bytes())),
                11 => match r.u32() {
                    9 => Reply::InstallRefused(9, r.bytes()),
                    cause => Reply::InstallRefused(cause, Vec::new()),
                },
                2 => Reply::Refused(String::from_utf8(r.bytes()).unwrap()),
                22 => {
                    assert!(r.0.is_empty(), "trailing PlacePublished bytes");
                    Reply::Published
                }
                tag => Reply::Other(tag),
            };
        }
    }

    /// `HostStage` for `next`, to install over activation `activation` of `store`.
    fn stage(&mut self, next: &Release, store: (u64, u64), activation: u64, predecessor: &[u8]) {
        let mut w = Vec::new();
        let bytes = |w: &mut Vec<u8>, x: &[u8]| {
            w.extend_from_slice(&(x.len() as u32).to_le_bytes());
            w.extend_from_slice(x);
        };
        w.extend_from_slice(&6u32.to_le_bytes());
        bytes(&mut w, &next.recipe.factory.revision.0);
        bytes(&mut w, &next.digest);
        bytes(&mut w, next.plan.target.as_bytes());
        for word in [store.0, store.1, activation] {
            w.extend_from_slice(&word.to_le_bytes());
        }
        bytes(&mut w, predecessor);
        w.extend_from_slice(&PAUSE_MS.to_le_bytes());
        w.extend_from_slice(&[0; 32]); // No release tree.
        self.send(&w);
    }
}

/// The image digest and revision an encoded Describe names.
type Described = (Vec<u8>, Vec<u8>);

fn described(describe: &[u8]) -> Described {
    let mut r = Words(describe);
    let _magic_and_version = r.take(8);
    let digest = r.bytes();
    let _target = r.bytes();
    let _n_place = r.u64();
    (digest, r.bytes())
}

struct Words<'a>(&'a [u8]);

impl<'a> Words<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        head
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take(8).try_into().unwrap())
    }
    fn bytes(&mut self) -> Vec<u8> {
        let n = self.u32() as usize;
        self.take(n).to_vec()
    }
}

/// The Front's side of the Place's front socket (RUNNER-SPEC §3 "Session hooks"):
/// it answers each `CutSessions(g)` with `SessionsCut(g)`, in order, and reads
/// past every other output. A drain and a resident switch each wait on that
/// answer while the relay lives. Each frame is a u32 length and a codec body
/// whose variant tag is its declared position as a u32 (SEM-10):
/// `CutSessions` is `FrontOut` variant 20 and `SessionsCut` is `FrontIn` variant 7.
fn answer_cuts(mut front: UnixStream) {
    const CUT_SESSIONS: u32 = 20;
    const SESSIONS_CUT: u32 = 7;
    std::thread::spawn(move || {
        loop {
            let mut size = [0; 4];
            if front.read_exact(&mut size).is_err() {
                return;
            }
            let mut body = vec![0; u32::from_le_bytes(size) as usize];
            if front.read_exact(&mut body).is_err() {
                return;
            }
            let mut r = Words(&body);
            if body.len() == 12 && r.u32() == CUT_SESSIONS {
                let mut frame = 12u32.to_le_bytes().to_vec();
                frame.extend_from_slice(&SESSIONS_CUT.to_le_bytes());
                frame.extend_from_slice(r.take(8));
                if front.write_all(&frame).is_err() {
                    return;
                }
            }
        }
    });
}

const INSTALL_PLACE: u32 = 2;
const INSTALL_PREDECESSOR: u32 = 9;

pub(super) fn exercise(pool: &hirsel_rt_kernel::units::HostPool, starter: &Path) {
    let installer = place_installer();
    let loader = installer.loader();
    let first = admitted(
        installer,
        &starter.join("release"),
        &starter.join("place.mod"),
    );
    let next = admitted(
        installer,
        &starter.join("next-release"),
        &starter.join("next.mod"),
    );
    assert_ne!(
        first.recipe.factory.revision, next.recipe.factory.revision,
        "the edited body must move the release's revision"
    );
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir(work.path().join("web")).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let diagnostics = work.path().join("stderr");
    let (control, host) = UnixStream::pair().unwrap();
    let (front, relay) = UnixStream::pair().unwrap();
    answer_cuts(relay);
    host.set_read_timeout(Some(Duration::from_secs(120)))
        .unwrap();
    let mut host = Host(host);
    let said = || std::fs::read_to_string(&diagnostics).unwrap_or_default();
    ContainedWorker::scope(|runtime| {
        let slot = PackedSlot::new(loader);
        let mut place = slot
            .stage(runtime, 0, &first.image, first.plan.root_limit, N_PLACE)
            .and_then(|staged| staged.publish(runtime))
            .unwrap();
        let query = place
            .entries()
            .iter()
            .find(|row| {
                row.candidate.operation.kind() == RegistrationKind::Query
                    && row.key.windows(5).any(|part| part == b"notes")
            })
            .expect("starter notes query")
            .key
            .clone();
        let mut worker = loader.worker();
        let mut declarations = || {
            place.with_entry(
                runtime,
                &mut worker,
                RegistrationKind::Query,
                &query,
                |_, call| Ok(call.query_declarations().expect("notes table slots")),
            )
        };
        let first_slots = declarations().expect("first row call wakes the starter");
        assert_eq!(declarations(), Ok(first_slots));
        let mut head = place.head_checkout();
        let stop = place.stop_handle();
        let grants = ExecutionGrants::open(
            &first.plan,
            ExecutionScope {
                workdir: std::fs::File::open(work.path()).unwrap().into(),
                assets: None,
                args: ["--hirsel-activation=0", "--origin", "http://127.0.0.1:1"]
                    .map(|word| word.as_bytes().to_vec())
                    .into(),
                launch: serving_launch(&first.recipe, first.digest, &first.plan.target, N_PLACE)
                    .with_serving_generation(1),
                stdout: None,
                stderr: Some(std::fs::File::create(&diagnostics).unwrap().into()),
                serving: Some(ServingScope {
                    front,
                    control,
                    places: None,
                    scratch: scratch.path().to_owned(),
                }),
            },
        )
        .unwrap();
        let drain = grants.stop_request().expect("the starter holds Process");
        let (ended, end) = std::sync::mpsc::channel();
        // SAFETY: the grants come from the plan of the release this image was
        // built from, and nothing else enters its Execution.
        let root = unsafe {
            place.serve(runtime, &mut loader.worker(), pool, grants, move |result| {
                let _ = ended.send(result);
            })
        }
        .unwrap();

        let opened = host.frame();
        let mut r = Words(&opened);
        assert_eq!(r.u32(), 0, "the Place opens its Store: {}", said());
        let (mut activation, store) = (r.u64(), (r.u64(), r.u64()));
        let (_release, _ready_ns, _ingress_sockets, read) =
            (r.bytes(), r.u64(), r.u64(), r.bytes());
        // The open reports the Describe of the release it serves.
        assert_eq!(
            described(&r.bytes()).1,
            first.recipe.factory.revision.0,
            "{}",
            said()
        );
        // The Store read: its identity words, then the binding of its activation.
        let mut bound = read[20..52].to_vec();
        host.send(&4u32.to_le_bytes());

        // A host that staged nothing gets `PlaceInstallRefused(InstallPlace)`.
        host.stage(&next, store, activation, &bound);
        assert_eq!(
            host.answer(),
            Reply::InstallRefused(INSTALL_PLACE, Vec::new()),
            "{}",
            said()
        );

        // Each switch alternates the two releases. The predecessor drains until
        // its Runner retires it after `HostPublished`; the host then reaps it, so
        // the head holds only the serving generation and the next switch stages.
        // Registration ids: the root is 1 and every stage takes the next one.
        let (mut serving_id, mut last_id) = (1, 1);
        let mut stale = bound.clone();
        stale[31] ^= 1;
        let mut root = Some(root);
        let mut current: Option<PackedPlace> = None;
        // The published generation pins its own directory. A same-root Stage
        // still checks the Store predecessor and can be abandoned independently.
        let same = PackedImage::live(installer, &first.recipe, ContentHash(first.digest))
            .unwrap()
            .unwrap();
        let same_stage = slot
            .stage_replacement(runtime, &head, &same, first.plan.root_limit, N_PLACE)
            .unwrap();
        last_id += 1;
        host.stage(&first, store, activation, &stale);
        assert_eq!(
            host.answer(),
            Reply::InstallRefused(INSTALL_PREDECESSOR, bound.clone())
        );
        same_stage.abandon(runtime).unwrap();
        for switch in 1..=3 {
            let to = if switch % 2 == 1 { &next } else { &first };
            let stage = |runtime: &mut ContainedWorker, head: &HeadCheckout| {
                slot.stage_replacement(runtime, head, &to.image, to.plan.root_limit, N_PLACE)
            };
            // A candidate staged over a binding the Store no longer holds is
            // refused with the one it holds, and the current generation serves on.
            let refused =
                stage(runtime, &head).unwrap_or_else(|e| panic!("switch {switch}: {e:?}"));
            last_id += 1;
            host.stage(to, store, activation, &stale);
            let Reply::InstallRefused(INSTALL_PREDECESSOR, held) = host.answer() else {
                panic!("switch {switch}: stale predecessor accepted: {}", said());
            };
            if switch == 1 {
                assert_eq!(held, bound, "the Store holds the binding it opened with");
            } else {
                assert_ne!(held, stale, "switch {switch}: the binding moves on install");
                bound = held;
            }
            refused.abandon(runtime).unwrap();

            let staged = stage(runtime, &head).unwrap();
            last_id += 1;
            host.stage(to, store, activation, &bound);
            assert_eq!(
                host.answer(),
                Reply::Staged(
                    activation + 1,
                    (to.digest.to_vec(), to.recipe.factory.revision.0.to_vec())
                ),
                "switch {switch}: {}",
                said()
            );
            let published = staged.publish(runtime).unwrap();
            head = published.head_checkout();
            // Until Runner retires the predecessor, the head holds two generations.
            assert_eq!(
                stage(runtime, &head).err(),
                Some(PackedError::Draining(serving_id)),
                "switch {switch}"
            );
            host.send(&7u32.to_le_bytes());
            assert_eq!(
                host.answer(),
                Reply::Published,
                "switch {switch}: {}",
                said()
            );

            let retired = || match (&root, &current) {
                (Some(root), _) => root.retired(),
                (None, Some(place)) => place.retired(),
                (None, None) => unreachable!(),
            };
            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            while !retired() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "switch {switch}: Runner never retired generation {serving_id}: {}",
                    said()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            match root.take() {
                Some(root) => assert_eq!(root.reap(runtime), Ok(true)),
                None => current.take().unwrap().retire(runtime).unwrap(),
            }
            current = Some(published);
            stale = std::mem::take(&mut bound);
            (serving_id, activation) = (last_id, activation + 1);
        }

        stop.request_drain(&drain);
        assert_eq!(
            end.recv_timeout(Duration::from_secs(120)),
            Ok(Ok(0)),
            "the Place drains and ends: {}",
            said()
        );
        drop(current);
    })
    .unwrap();
    // DRV-5 Ownership: the refused stages, the abandoned same-root candidate, the
    // stale-predecessor handoffs and every retired predecessor left no orphan pin
    // or owner. Once the releases give up their own images, the loader holds none.
    drop((first, next));
    loader.reclaim().unwrap();
    assert_eq!((loader.installed(), loader.live_images()), (0, 0));
}
