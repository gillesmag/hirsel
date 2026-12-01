//! The generated starter served from its Place module in a pool Execution, and
//! switched to an edited release by its resident Runner (packing.md, "The host
//! asks the resident Runner for the switch with two frames").
use super::*;
use hirsel_core_rt::entry::{ExecutionGrants, ExecutionScope, ServingScope};
use hirsel_pack::packed_place::{PackedImage, PackedSlot, serving_launch};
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
    Installed(u64, bool),
    InstallRefused(u32, Vec<u8>),
    Refused(String),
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

    /// The Place's next answer, past its write acknowledgements and wake reports.
    fn answer(&mut self) -> Reply {
        loop {
            let frame = self.frame();
            let mut r = Words(&frame);
            return match r.u32() {
                9 | 14 => continue,
                5 => Reply::Installed(r.u64(), r.take(1)[0] == 1),
                11 => match r.u32() {
                    9 => Reply::InstallRefused(9, r.bytes()),
                    cause => Reply::InstallRefused(cause, Vec::new()),
                },
                2 => Reply::Refused(String::from_utf8(r.bytes()).unwrap()),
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
        self.send(&w);
    }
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

const INSTALL_PLACE: u32 = 2;
const INSTALL_PREDECESSOR: u32 = 9;

pub(super) fn exercise(pool: &hirsel_rt_kernel::units::HostPool, starter: &Path) {
    // Runner's serving path still reads launch words, which PACK-7 keeps out of
    // every pack host's mask; the pack host refuses this module `Import(160)`.
    let installer = launch_installer();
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
    let (front, _front) = UnixStream::pair().unwrap();
    host.set_read_timeout(Some(Duration::from_secs(120)))
        .unwrap();
    let mut host = Host(host);
    let said = || std::fs::read_to_string(&diagnostics).unwrap_or_default();
    ContainedWorker::scope(|runtime| {
        let slot = PackedSlot::new(loader);
        let place = slot
            .stage(runtime, 0, &first.image, first.plan.root_limit, N_PLACE)
            .and_then(|staged| staged.publish(runtime))
            .unwrap();
        let head = place.head_checkout();
        let stop = place.stop_handle();
        let grants = ExecutionGrants::open(
            &first.plan,
            ExecutionScope {
                workdir: std::fs::File::open(work.path()).unwrap().into(),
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
        unsafe {
            place.serve(runtime, &mut loader.worker(), pool, grants, move |result| {
                let _ = ended.send(result);
            })
        }
        .unwrap();

        let opened = host.frame();
        let mut r = Words(&opened);
        assert_eq!(r.u32(), 0, "the Place opens its Store: {}", said());
        let (activation, store) = (r.u64(), (r.u64(), r.u64()));
        let (_release, _ready_ns, read) = (r.bytes(), r.u64(), r.bytes());
        // The Store read: its identity words, then the binding of its activation.
        let bound = read[20..52].to_vec();
        host.send(&4u32.to_le_bytes());

        // A host that staged nothing gets `PlaceInstallRefused(InstallPlace)`.
        host.stage(&next, store, activation, &bound);
        assert_eq!(
            host.answer(),
            Reply::InstallRefused(INSTALL_PLACE, Vec::new()),
            "{}",
            said()
        );

        // A candidate staged over a binding the Store no longer holds is refused
        // with the one it holds, and the first generation keeps serving.
        let mut stale = bound.clone();
        stale[31] ^= 1;
        let refused = slot
            .stage_replacement(runtime, &head, &next.image, next.plan.root_limit, N_PLACE)
            .unwrap();
        host.stage(&next, store, activation, &stale);
        assert_eq!(
            host.answer(),
            Reply::InstallRefused(INSTALL_PREDECESSOR, bound.clone()),
            "{}",
            said()
        );
        refused.abandon(runtime).unwrap();

        let staged = slot
            .stage_replacement(runtime, &head, &next.image, next.plan.root_limit, N_PLACE)
            .unwrap();
        host.stage(&next, store, activation, &bound);
        assert_eq!(
            host.answer(),
            Reply::Installed(activation + 1, false),
            "{}",
            said()
        );
        let second = staged.publish(runtime).unwrap();
        host.send(&7u32.to_le_bytes());

        stop.request_drain(&drain);
        assert_eq!(
            end.recv_timeout(Duration::from_secs(120)),
            Ok(Ok(0)),
            "the Place drains and ends: {}",
            said()
        );
        drop(second);
    })
    .unwrap();
}
