#[test]
fn exchange_streams_fixed_class_template_and_reports_missing_template() {
    use super::{
        Upload, context::Target, conversation::Exchange, finite::Envelope, receipt::Location,
    };
    use crate::{
        launcher::session::{Attempt, Group, Wire},
        operator::*,
    };
    use hirsel_core_driver::code_admission::{ObjectKey, ObjectKind};
    use hirsel_core_driver::code_store::CodeStore;
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::Identity;
    use hirsel_core_ir::release_recipe::{Backend, Export, Launch, ObjectRef, Recipe, Serve};
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    const AUTHORITY: u128 = 0x0102030405060708090a0b0c0d0e0f10;
    const REQ_OK: [u8; 16] = [0x61; 16];
    const REQ_MISS: [u8; 16] = [0x62; 16];
    let (hi, lo) = ((AUTHORITY >> 64) as u64, AUTHORITY as u64);

    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT").unwrap_or_else(|| "/tmp".into());
    let temp = tempfile::tempdir_in(parent).unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    crate::launcher::admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let (limits, policy) = crate::launcher::admit::read_envelope(&state).unwrap();
    let bounds = super::bounds::to_wire(&limits, policy, &state).unwrap();

    let code_dir = root.join("code-store");
    let store = CodeStore::new(&code_dir);

    let tmpl_body_bytes = b"template-body-payload";
    let tmpl_body_hash = store.put(ObjectKind::Value, tmpl_body_bytes).unwrap().hash;
    let tmpl_recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("tmpl@1/main/main").unwrap()),
            ContentHash::default(),
            ContentHash::default(),
            Serve::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        values: vec![ObjectRef {
            hash: tmpl_body_hash,
            len: tmpl_body_bytes.len() as u64,
        }],
        foreign_modules: vec![],
        foreign_archives: vec![],
        toolchain: vec![],
        prepared: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: bounds.target.clone(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            sizing: None,
            grants: vec![],
        },
    };
    let tmpl_recipe_bytes = tmpl_recipe.encode();
    let tmpl_recipe_hash = store
        .put(ObjectKind::Recipe, &tmpl_recipe_bytes)
        .unwrap()
        .hash;

    let hub_body_bytes = b"hub-body-payload";
    let hub_body_hash = store.put(ObjectKind::Value, hub_body_bytes).unwrap().hash;
    let hub_recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("hub@1/main/main").unwrap()),
            ContentHash::default(),
            ContentHash::default(),
            Serve::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        values: vec![ObjectRef {
            hash: hub_body_hash,
            len: hub_body_bytes.len() as u64,
        }],
        foreign_modules: vec![],
        foreign_archives: vec![],
        toolchain: vec![],
        prepared: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: bounds.target.clone(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            sizing: None,
            grants: vec![],
        },
    };
    let hub_recipe_bytes = hub_recipe.encode();
    let hub_recipe_hash = store
        .put(ObjectKind::Recipe, &hub_recipe_bytes)
        .unwrap()
        .hash;

    let sock_path = state.join("operator.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    fn read_ask(socket: &mut UnixStream) -> Ask {
        let mut size = [0; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Ask::decode(&body).unwrap()
    }
    fn send_answer(socket: &mut UnixStream, reply: Answer) {
        let bytes = reply.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    }
    fn read_stream(socket: &mut UnixStream, expect_req: &[u8], expect_a: Attempt) -> Vec<u8> {
        let mut collected = Vec::new();
        loop {
            match read_ask(socket) {
                Ask::Data(d, a, chunk) => {
                    assert_eq!(d, expect_req);
                    assert_eq!(a, expect_a);
                    collected.extend_from_slice(&chunk);
                }
                Ask::End(d, a) => {
                    assert_eq!(d, expect_req);
                    assert_eq!(a, expect_a);
                    return collected;
                }
                other => panic!("expected Data/End, got {other:?}"),
            }
        }
    }

    let done = Arc::new(AtomicBool::new(false));
    let done_host = done.clone();
    let tmpl_recipe_bytes_host = tmpl_recipe_bytes.clone();
    let tmpl_recipe_hash_host = tmpl_recipe_hash.0;
    let tmpl_body_hash_host = tmpl_body_hash;
    let hub_body_hash_host = hub_body_hash;
    let missing_hash = [0xee; 32];
    let a1 = Attempt { hi: 0, lo: 1 };
    let a2 = Attempt { hi: 0, lo: 2 };

    let host = std::thread::spawn(move || {
        let mut served = 0usize;
        while served < 2 {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    assert_eq!(read_ask(&mut socket), Ask::Identify);
                    send_answer(&mut socket, Answer::Catalog(hi, lo));
                    let Ask::Pinned(got_hi, got_lo, inner) = read_ask(&mut socket) else {
                        panic!("expected pinned request");
                    };
                    assert_eq!((got_hi, got_lo), (hi, lo));
                    let Ask::Decide(req_id, _, _) = Ask::decode(&inner).unwrap() else {
                        panic!("expected Decide");
                    };
                    if req_id == REQ_OK {
                        // 1. Host requests the missing fixed-class template recipe.
                        send_answer(
                            &mut socket,
                            Answer::Need(
                                req_id.clone(),
                                a1,
                                vec![Needed::Recipe(tmpl_recipe_hash_host)],
                                true,
                            ),
                        );
                        let got_recipe = read_stream(&mut socket, &req_id, a1);
                        assert_eq!(got_recipe, tmpl_recipe_bytes_host);

                        // 2. Host requests the template's value object on attempt a1.
                        send_answer(
                            &mut socket,
                            Answer::Need(
                                req_id.clone(),
                                a1,
                                vec![Needed::Object(ObjectKey {
                                    kind: ObjectKind::Value,
                                    hash: tmpl_body_hash_host,
                                })],
                                true,
                            ),
                        );
                        let got_tmpl_obj = read_stream(&mut socket, &req_id, a1);
                        assert!(
                            got_tmpl_obj
                                .windows(tmpl_body_bytes.len())
                                .any(|w| w == tmpl_body_bytes),
                            "template body payload missing from streamed object frames"
                        );

                        // 3. Host requests the Hub's value object on fresh attempt a2.
                        send_answer(
                            &mut socket,
                            Answer::Need(
                                req_id.clone(),
                                a2,
                                vec![Needed::Object(ObjectKey {
                                    kind: ObjectKind::Value,
                                    hash: hub_body_hash_host,
                                })],
                                true,
                            ),
                        );
                        let got_hub_obj = read_stream(&mut socket, &req_id, a2);
                        assert!(
                            got_hub_obj
                                .windows(hub_body_bytes.len())
                                .any(|w| w == hub_body_bytes),
                            "hub body payload missing from streamed object frames"
                        );

                        let empty_report = Report {
                            archive: None,
                            fetch_ns: None,
                            assemble_ns: None,
                            pause: Pause::NotStarted,
                            preview: Preview::default(),
                        };
                        send_answer(
                            &mut socket,
                            Answer::State(
                                req_id,
                                Principal::Uid(1001),
                                Group {
                                    name: "hub".into(),
                                    incarnation: 1,
                                },
                                Input::Attested(hub_recipe_hash.0.to_vec(), vec![]),
                                Phase::Installed(1, vec![0x11; 32], empty_report),
                            ),
                        );
                    } else {
                        assert_eq!(req_id, REQ_MISS);
                        send_answer(
                            &mut socket,
                            Answer::Need(
                                req_id.clone(),
                                a1,
                                vec![Needed::Recipe(missing_hash)],
                                true,
                            ),
                        );
                        let got_recipe = read_stream(&mut socket, &req_id, a1);
                        assert!(got_recipe.is_empty(), "missing recipe must send empty End");
                        let empty_report = Report {
                            archive: None,
                            fetch_ns: None,
                            assemble_ns: None,
                            pause: Pause::NotStarted,
                            preview: Preview::default(),
                        };
                        send_answer(
                            &mut socket,
                            Answer::State(
                                req_id,
                                Principal::Uid(1001),
                                Group {
                                    name: "hub".into(),
                                    incarnation: 1,
                                },
                                Input::Attested(hub_recipe_hash.0.to_vec(), vec![]),
                                Phase::Failed(
                                    Class::Invalid,
                                    "missing fixed-class template for Places `repos`".into(),
                                    empty_report,
                                ),
                            ),
                        );
                    }
                    served += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if done_host.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
        served
    });

    let config = root.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(config.join("hirsel"), fs::Permissions::from_mode(0o700)).unwrap();
    let pin = config.join("hirsel/contexts.json");
    fs::write(
        &pin,
        serde_json::json!({
            "active": "test",
            "entries": {
                "test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{AUTHORITY:032x}")
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();

    let target = Target::resolve(Some(pin.to_str().unwrap())).unwrap();
    let upload = Upload {
        store: store.clone(),
        root: hub_recipe_hash,
        recipe: hub_recipe,
        limits,
    };

    let loc_ok = Location::new(AUTHORITY, &REQ_OK).unwrap();
    let mut env_ok = Envelope::read("op decide");
    Exchange {
        target: &target,
        authority: AUTHORITY,
        d: &REQ_OK,
        upload: Some(&upload),
        source: None,
        assets: None,
        location: &loc_ok,
        wait: None,
        plan: false,
    }
    .run(
        &Ask::Decide(
            REQ_OK.to_vec(),
            vec![0xaa; 32],
            Verdict::Approve(Fates::default()),
        ),
        &mut env_ok,
    )
    .unwrap();
    assert_eq!(env_ok.exit, 0);

    let loc_miss = Location::new(AUTHORITY, &REQ_MISS).unwrap();
    let mut env_miss = Envelope::read("op decide");
    Exchange {
        target: &target,
        authority: AUTHORITY,
        d: &REQ_MISS,
        upload: Some(&upload),
        source: None,
        assets: None,
        location: &loc_miss,
        wait: None,
        plan: false,
    }
    .run(
        &Ask::Decide(
            REQ_MISS.to_vec(),
            vec![0xaa; 32],
            Verdict::Approve(Fates::default()),
        ),
        &mut env_miss,
    )
    .unwrap();
    assert_eq!(env_miss.exit, 1);
    assert_eq!(env_miss.outcome["kind"], "Failed");

    done.store(true, Ordering::Release);
    assert_eq!(host.join().unwrap(), 2);
}
