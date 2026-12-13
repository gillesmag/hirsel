use super::super::session::{HostCommand, HostReply, Role, tests::serve_fixture};
use super::retirement_law::{notice, order, reply};
use super::*;
use hirsel_core_driver::native::recipe_build::{packed_module, parse_root};
use hirsel_core_driver::native::recipe_grants::grant_units;
use std::collections::BTreeSet;
use std::fs;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[test]
fn dev_pack_refuses_places_and_positive_core_grants() {
    use hirsel_launch::{CallSource, CalledSlot, PlacesService, Services};

    let services = |places| Services {
        places: Some(places),
        ..Services::default()
    };
    assert_eq!(dev_pack_service_refusal(&Services::default()), None);
    let mut granted = Services {
        cores: Some(0),
        ..Services::default()
    };
    assert_eq!(dev_pack_service_refusal(&granted), None);
    granted.handover = Some((1, 1, false));
    assert_eq!(
        dev_pack_service_refusal(&granted),
        Some("Handover requires a dedicated process")
    );
    granted.handover = None;
    granted.cores = Some(1);
    assert!(dev_pack_service_refusal(&granted).is_some());
    assert_eq!(
        dev_pack_service_refusal(&services(PlacesService::default())),
        None
    );

    for places in [
        PlacesService {
            params: vec![(0, "items".into())],
            ..PlacesService::default()
        },
        PlacesService {
            called: vec![CalledSlot {
                position: 0,
                name: "hub".into(),
                source: CallSource::ClassChild,
            }],
            ..PlacesService::default()
        },
        PlacesService {
            seed: true,
            ..PlacesService::default()
        },
    ] {
        assert_eq!(
            dev_pack_service_refusal(&services(places)),
            Some("the Place has places grants")
        );
    }
}

/// Invariant C (VN-04): a launcher that stops reading notices does not freeze
/// the host under `board`. Once more notices wait than the socket and the
/// backlog hold, the host closes with `NoticesStalled` at its next order.
#[test]
fn unread_notices_close_the_host_instead_of_hanging() {
    let (notices, launcher) = UnixStream::pair().unwrap();
    // Without the backlog an order parks in its notice write and never returns;
    // shutting the reader down then lets that run fail instead of hanging.
    let reader = launcher.try_clone().unwrap();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let waited = finished.recv_timeout(Duration::from_secs(60));
        if waited == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let _ = reader.shutdown(std::net::Shutdown::Both);
        }
    });
    let child = Child {
        group: super::super::laws::group(),
        role: Role::Serving(1),
    };
    let closed = HostPool::scope(2, POOL_BYTES, |pool| {
        let mut host = Host {
            compiler: hirsel_compiler_id::IDENTITY,
            pool,
            workspace: super::WorkspacePool::new(super::WorkspaceSettings::DEFAULT),
            installer: start_installer(hirsel_compiler::DEFAULT_RETIRED_BYTES).unwrap(),
            board: Arc::new(Mutex::new(Board::new(notices).unwrap())),
            places: BTreeMap::new(),
            admitted: AdmittedCache::default(),
        };
        ContainedWorker::scope(|runtime| {
            // Each Publish of a Place the host does not serve completes with
            // one `Unstaged` notice that nobody reads.
            (0..1 << 16).find_map(|_| {
                let (mut ours, theirs) = UnixStream::pair().unwrap();
                write_message(&mut ours, &Order::Publish(child.clone()).encode(), &[]).unwrap();
                ours.shutdown(std::net::Shutdown::Write).unwrap();
                host.orders(
                    runtime,
                    theirs,
                    &super::super::session::PoolId::Static("g".into()),
                )
                .err()
            })
        })
        .unwrap()
    })
    .unwrap();
    drop(done);
    let error = closed.expect("the host closed while its notices went unread");
    assert!(
        error
            .get_ref()
            .is_some_and(|why| why.is::<NoticesStalled>()),
        "{error}"
    );
    drop(launcher);
}

#[test]
fn packed_open_place_serves_with_store_authority_only() {
    packed_open_place_serves("cranelift", false);
}

#[test]
fn packed_open_place_serves_with_llvm_partitioned_module() {
    packed_open_place_serves("llvm", true);
}

fn packed_open_place_serves(backend: &str, optimize: bool) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let compiler = repo.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    let work = tempfile::tempdir().unwrap();
    let artifacts = match std::env::var_os("HIRSEL_PACKED_TEST_ARTIFACTS") {
        Some(path) => tempfile::tempdir_in(path),
        None => tempfile::tempdir(),
    }
    .unwrap();
    let dir = artifacts.path();
    let code = dir.join("code");
    let module = dir.join("place.mod");
    let compiler_store = work.path().join("compiler-store");
    let libraries = dir.join("libraries");
    let workspace = libraries.join("programs");
    let sources = workspace.join("place");
    fs::create_dir_all(&sources).unwrap();
    let repo = repo.canonicalize().unwrap();
    for lib in ["core", "std"] {
        std::os::unix::fs::symlink(repo.join("core").join(lib), libraries.join(lib)).unwrap();
    }
    for package in ["runner", "store", "claim_rule"] {
        let path = workspace.join(package);
        fs::create_dir(&path).unwrap();
        let package_sources = repo.join("core/programs").join(package);
        let manifest = fs::read_to_string(package_sources.join("hirsel.hcfg")).unwrap();
        match manifest.split_once("    tests: Some(Tests(") {
            Some((production, _)) => {
                fs::write(path.join("hirsel.hcfg"), format!("{production})\n"))
            }
            None => fs::write(path.join("hirsel.hcfg"), manifest),
        }
        .unwrap();
        for entry in fs::read_dir(&package_sources).unwrap() {
            let entry = entry.unwrap();
            if entry.path().extension().is_some_and(|ext| ext == "hirsel") {
                fs::copy(entry.path(), path.join(entry.file_name())).unwrap();
            }
        }
        let observe = package_sources.join("observe");
        if observe.is_dir() {
            let target = path.join("observe");
            fs::create_dir(&target).unwrap();
            for entry in fs::read_dir(observe).unwrap() {
                let entry = entry.unwrap();
                if entry.path().extension().is_some_and(|ext| ext == "hirsel") {
                    fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
                }
            }
        }
    }
    fs::write(
        workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"place\", \"runner\", \"store\", \"claim_rule\"])\n",
    )
    .unwrap();
    fs::write(
        sources.join("hirsel.hcfg"),
        include_str!("../../testdata/hosted_open_place/hirsel.hcfg"),
    )
    .unwrap();
    fs::write(
        sources.join("main.hirsel"),
        include_str!("../../testdata/hosted_open_place/main.hirsel"),
    )
    .unwrap();
    let build_recipe = |code: &Path| {
        let build = Command::new(&compiler)
            .arg("build")
            .arg(&sources)
            .arg("--libraries")
            .arg(&libraries)
            .args([
                "--source-core",
                "--backend",
                backend,
                "--emit",
                "recipe",
                "--set",
                "place.n_place=16777216",
            ])
            .arg("--code-store")
            .arg(code)
            .arg("--store")
            .arg(&compiler_store)
            .env("XDG_CACHE_HOME", work.path().join("cache"))
            .env("XDG_DATA_HOME", work.path().join("data"))
            .env("HIRSEL_MEMORY_LIMIT", "2G")
            .env("HIRSEL_JOBS", "1")
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}: {}",
            build.status,
            String::from_utf8_lossy(&build.stderr)
        );
        parse_root(std::str::from_utf8(&build.stdout).unwrap().trim()).unwrap()
    };
    let root = build_recipe(&code);
    let compiler = hirsel_compiler_id::IDENTITY;
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let n_place = {
        let (release, _) =
            admit_packed(compiler, &code, listed(&code, root), decoded_limit, None).unwrap();
        let grants = grant_units(release.recipe());
        assert_eq!(
            grants,
            BTreeSet::from(["Clock", "Dir=.", "Random", "Tasks"].map(String::from))
        );
        release.recipe().launch.n_place
    };
    let mut options = NativeOptions::development(
        compiler,
        hirsel_core_driver::host::HOST_TARGET.triple().to_owned(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        module.clone(),
        dir.join("assembly-store"),
    );
    options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
    let first = packed_module(
        &CodeStore::new(&code),
        root,
        &local_admission_limits(),
        &options,
    )
    .unwrap()
    .expect("an open-class Place must assemble a packed module");
    let refused = if backend == "cranelift" {
        use super::prepare_law::Candidate;
        let broken = dir.join("migration-fault");
        fs::create_dir(&broken).unwrap();
        let original = fs::read_to_string(sources.join("main.hirsel")).unwrap();
        let schema = "fn schema(mut _declaration: store.Declare) -> Result[(), store.Error] {\n";
        let broken_source = original.replace(
            &format!("{schema}    Ok(())"),
            &format!("{schema}    Error(MigrationFault)"),
        );
        assert_ne!(broken_source, original);
        fs::write(sources.join("main.hirsel"), broken_source).unwrap();
        let root = build_recipe(&broken);
        fs::write(sources.join("main.hirsel"), original).unwrap();
        let mut options = options.clone();
        options.output = dir.join("refused.mod");
        let product = packed_module(
            &CodeStore::new(&broken),
            root,
            &local_admission_limits(),
            &options,
        )
        .unwrap()
        .expect("an admitted candidate can refuse its migration");
        // Another valid module must not inherit the original recipe's grants.
        let original = DevModule::open(first.executable.clone()).unwrap();
        let admit = || DevAdmission::check(compiler, code.clone(), original.root(), None).unwrap();
        let other = DevModule::open(product.executable.clone()).unwrap();
        assert_ne!(other.root(), original.root());
        assert_eq!(
            other.bind(admit()).err().unwrap(),
            "the module names another release"
        );
        let checked = admit();
        let (image, serving, _) = original.bind(checked).unwrap();
        assert_eq!(image.recipe, Some(serving.root.0));
        assert_eq!(
            image.digest,
            hirsel_mod::digest(&fs::read(&first.executable).unwrap()).0
        );
        Some(Candidate::read(
            broken.clone(),
            listed(&broken, root),
            product.executable,
        ))
    } else {
        None
    };
    fs::remove_dir_all(compiler_store).unwrap();
    let module = first.executable;
    let first_bytes = fs::read(&module).unwrap();
    let parsed = hirsel_mod::Module::parse(&first_bytes).unwrap();
    for symbol in ["hirsel_core_ingress_right", "hirsel_core_launch_word"] {
        let forbidden = hirsel_mod::row(symbol).unwrap();
        assert!(
            !parsed.imports().any(|row| row == forbidden),
            "packed serving must not import {symbol}"
        );
    }
    assert_eq!(
        parsed.header.backend,
        if backend == "llvm" {
            hirsel_mod::Backend::Llvm
        } else {
            hirsel_mod::Backend::Cranelift
        }
    );
    if backend == "llvm" {
        let warm_out = dir.join("place-warm.mod");
        let mut warm_options = options.clone();
        warm_options.output = warm_out.clone();
        let warm = packed_module(
            &CodeStore::new(&code),
            root,
            &local_admission_limits(),
            &warm_options,
        )
        .unwrap()
        .expect("warm LLVM packed module");
        assert_eq!(warm.compiled, 0, "warm LLVM packed module hit cache");
        assert_eq!(
            warm.reach.std_lowered, 0,
            "warm LLVM packed module reused cached std_side"
        );
        assert_eq!(
            fs::read(&warm_out).unwrap(),
            first_bytes,
            "warm LLVM packed module matches cold bytes"
        );
    }

    let store = work.path().join("store");
    let scratch = work.path().join("scratch");
    fs::create_dir(&store).unwrap();
    fs::create_dir(&scratch).unwrap();
    let (control, mut life) = UnixStream::pair().unwrap();
    let (front, mut ingress) = UnixStream::pair().unwrap();
    let (notices, mut launcher) = UnixStream::pair().unwrap();
    for stream in [&life, &ingress, &launcher] {
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
    }
    let child = Child {
        group: super::super::laws::group(),
        role: Role::Serving(1),
    };
    let digest = hirsel_mod::digest(&fs::read(&module).unwrap()).0;
    let records_dir = work.path().join("objects");
    fs::create_dir(&records_dir).unwrap();
    let records = super::super::objects::Records::open(&records_dir).unwrap();
    let record = hirsel_core_driver::AssemblyRecord::new_packed(
        listed(&code, root),
        ContentHash::default(),
        decoded_limit,
        &first_bytes,
    );
    records
        .put_assembly(
            &record,
            super::super::objects::AssembledArtifact::Packed(&first_bytes),
        )
        .unwrap();
    let mut serve = serve_fixture(0, None);
    serve.room = crate::launcher::session::ServingRoom::Required(
        crate::launcher::session::ResolvedRoom::Pool(crate::launcher::session::PoolId::Static(
            "apps".into(),
        )),
    );
    serve.idle = 60_000;
    let start = Start {
        launch: Launch {
            group: child.group.clone(),
            assembly: digest.to_vec(),
            args: Vec::new(),
            mode: Mode::Serving(1, serve),
            recording: None,
            generation: [0; 32],
            place: None,
            seat: None,
            memory: None,
            net_allowances: None,
            core_allowances: None,
        },
        root: listed(&code, root),
        decoded_bytes: decoded_limit,
        code,
        module,
        digest,
        n_place,
        scratch,
        places: false,
        journal: false,
        entry_rights: false,
        resolver: None,
        assets: false,
        store: false,
    };
    HostPool::scope(2, POOL_BYTES, move |pool| {
        let installer = start_installer(hirsel_compiler::DEFAULT_RETIRED_BYTES)
        .unwrap();
        let mut host = Host {
            compiler,
            pool,
            workspace: super::WorkspacePool::new(super::WorkspaceSettings::DEFAULT),
            installer,
            board: Arc::new(Mutex::new(Board::new(notices).unwrap())),
            places: BTreeMap::new(),
            admitted: AdmittedCache::default(),
        };
        let group = fs::File::open(&store).unwrap();
        let stderr = null().unwrap();
        ContainedWorker::scope(move |runtime| {
            let mut wrong_room = start.clone();
            let Mode::Serving(_, serve) = &mut wrong_room.launch.mode else { unreachable!() };
            serve.room = crate::launcher::session::ServingRoom::OwnerPool("other".into());
            order(&mut host, runtime, Order::Start(Box::new(wrong_room)), &[]);
            assert!(matches!(notice(&mut launcher), Notice::Refused(c, reason) if c == child && reason == "start outside the locked Room"));
            let mut other = start.clone();
            other.digest[0] ^= 1;
            order(
                &mut host,
                runtime,
                Order::Start(Box::new(other)),
                &[
                    control.as_raw_fd(),
                    front.as_raw_fd(),
                    group.as_raw_fd(),
                    stderr.as_raw_fd(),
                ],
            );
            assert!(matches!(
                notice(&mut launcher),
                Notice::Refused(refused, reason)
                    if refused == child && reason == "install: NotAdmitted"
            ));
            let retry = refused.as_ref().map(|_| {
                super::prepare_law::Candidate::read(
                    start.code.clone(),
                    start.root,
                    start.module.clone(),
                )
            });
            let scratch = start.scratch.clone();
            order(
                &mut host,
                runtime,
                Order::Start(Box::new(start.clone())),
                &[
                    control.as_raw_fd(),
                    front.as_raw_fd(),
                    group.as_raw_fd(),
                    stderr.as_raw_fd(),
                ],
            );
            drop((control, front, group, stderr));
            assert_eq!(notice(&mut launcher), Notice::Started(child.clone()));
            let HostReply::Opened(opened) = reply(&mut life) else {
                panic!("the packed Place did not open its Store");
            };
            assert!(opened.version > 0);
            records.put_description(&record, &opened.describe).unwrap();
            let retained = records.module_path(record.identity);
            let read = |allowance| {
                super::super::objects::Records::read_module_description(&retained, allowance)
            };
            assert_eq!(read(n_place).unwrap().digest, digest);
            assert!(read(n_place + 1).is_none());
            fs::remove_file(&retained).unwrap();
            fs::write(&retained, &first_bytes[..first_bytes.len() - 1]).unwrap();
            assert!(read(n_place).is_none());
            write_message(&mut life, &HostCommand::StoreAccepted.encode(), &[]).unwrap();
            let route = status_route(&mut ingress);
            check_status(&mut ingress, route, 1, &opened.release);
            if let Some((refused, retry)) = refused.zip(retry) {
                super::prepare_law::migration_failure_and_retry(
                    &mut life,
                    &scratch,
                    n_place,
                    opened.version,
                    refused,
                    retry,
                );
                check_status(&mut ingress, route, 2, &opened.release);
            }

            order(&mut host, runtime, Order::Stop(child.clone()), &[]);
            assert_eq!(notice(&mut launcher), Notice::Drain(child.clone()));
            write_message(&mut life, &HostCommand::Drain.encode(), &[]).unwrap();
            assert_eq!(notice(&mut launcher), Notice::Ended(child, Status::Code(0)));
            if backend == "cranelift" {
                attested_generation_law::check_attested_generation(
                    &mut host, runtime, &mut launcher, start, work.path(),
                );
            }
        })
        .unwrap();
    })
    .unwrap();
}

pub(super) fn status_route(front: &mut UnixStream) -> u64 {
    let (routes, _) = read_message(front).unwrap();
    let mut routes = Reader::new(&routes);
    assert_eq!(routes.u32().unwrap(), 23); // Routes.
    let mut status_route = None;
    for key in 0..routes.u32().unwrap() {
        let (method, path) = (routes.string().unwrap(), routes.string().unwrap());
        if method == "GET" && path == "/hirsel/status" {
            status_route = Some(u64::from(key));
        }
    }
    status_route.expect("published status route")
}

// Advanced(store.Position) wakes readers independently of status exchanges and session cuts.
fn consume_advanced(frame: &mut Reader<'_>) {
    let _store_hi = frame.u64().unwrap();
    let _store_lo = frame.u64().unwrap();
    let _branch = frame.u32().unwrap();
    let _version = frame.u64().unwrap();
    assert!(frame.finished());
}

/// Answer the Place's `CutSessions` as a launcher Front does: `SessionsCut` for the same
/// generation, behind every `Closed` sent before it. A resident switch renews its rows,
/// and so lets the head answer `Published`, only after that answer (RUNNER-SPEC §6
/// "Resident switch").
pub(super) fn answer_cut(front: &mut UnixStream) {
    loop {
        let (payload, _) = read_message(front).unwrap();
        let mut frame = Reader::new(&payload);
        match frame.u32().unwrap() {
            11 => {
                // A Watermark advances the release fence; it carries no cut.
                let _generation = frame.u64().unwrap();
                let _position = frame.u64().unwrap();
            }
            13 => consume_advanced(&mut frame),
            20 => {
                let generation = frame.u64().unwrap();
                let mut cut = Writer::default();
                cut.u32(7); // SessionsCut.
                cut.u64(generation);
                write_message(front, &cut.0, &[]).unwrap();
                return;
            }
            other => panic!("unexpected Front output {other} before CutSessions"),
        }
    }
}

/// Send the exchange a launcher Front would send after parsing the HTTP head.
pub(super) fn check_status(front: &mut UnixStream, route: u64, session: u64, release: &[u8]) {
    let mut open = Writer::default();
    open.u32(0);
    open.u64(session);
    open.u32(0); // Peer4
    open.u32(0x7f000001);
    open.0.extend_from_slice(&12345u16.to_le_bytes());
    open.bytes(b"GET");
    open.bytes(b"/hirsel/status");
    open.option(&Some(route), |w, key| w.u64(*key));
    open.u64(hirsel_host_tools::monotonic_ns().unwrap());
    open.u32(0); // No trace context.
    open.u32(0); // No Caller.
    open.bytes(b""); // No credential.
    write_message(front, &open.0, &[]).unwrap();

    let request = b"GET /hirsel/status HTTP/1.1\r\nHost: local\r\nConnection: close\r\n\r\n";
    let mut sent = 0;
    let mut response = Vec::new();
    loop {
        let (payload, _) = read_message(front).unwrap();
        let mut frame = Reader::new(&payload);
        match frame.u32().unwrap() {
            1 => {
                assert_eq!(frame.u64().unwrap(), session);
                let credit = usize::try_from(frame.u64().unwrap()).unwrap();
                let end = (sent + credit).min(request.len());
                if end > sent {
                    let mut chunk = Writer::default();
                    chunk.u32(1); // Chunk.
                    chunk.u32(1); // One span.
                    chunk.u64(session);
                    chunk.u64((end - sent) as u64);
                    chunk.bytes(&request[sent..end]);
                    write_message(front, &chunk.0, &[]).unwrap();
                    sent = end;
                }
            }
            3 => {
                let mut bytes = 0usize;
                for _ in 0..frame.u32().unwrap() {
                    assert_eq!(frame.u64().unwrap(), session);
                    bytes += usize::try_from(frame.u64().unwrap()).unwrap();
                }
                let data = frame.bytes().unwrap();
                assert_eq!(data.len(), bytes);
                response.extend(data);
                let mut written = Writer::default();
                written.u32(5); // Written.
                written.u64(session);
                written.u64(bytes as u64);
                write_message(front, &written.0, &[]).unwrap();
            }
            11 => {
                // Watermarks advance the Front's release fence independently of this exchange.
                let _generation = frame.u64().unwrap();
                let _position = frame.u64().unwrap();
            }
            13 => consume_advanced(&mut frame),
            4 | 5 | 14 => {
                assert_eq!(frame.u64().unwrap(), session);
                break; // Close, Reusable, or ReleaseExchange.
            }
            other => panic!("unexpected Front reply {other}"),
        }
    }
    assert_eq!(sent, request.len());
    let response = String::from_utf8(response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let status: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(status["phase"], "ready");
    assert_eq!(status["release"], hirsel_core_ids::hex::encode(release));
}

/// The stored recipe `root` with its listed length, as the launcher's record gives it.
fn listed(code: &Path, root: ContentHash) -> hirsel_core_ir::release_recipe::ObjectRef {
    hirsel_core_ir::release_recipe::ObjectRef {
        hash: root,
        len: CodeStore::new(code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, root)
            .unwrap()
            .len(),
    }
}

#[path = "attested_generation_law.rs"]
mod attested_generation_law;
