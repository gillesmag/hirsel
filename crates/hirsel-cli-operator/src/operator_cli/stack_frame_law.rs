//! StackSave frame laws: an over-frame Stack is refused permanently, live and in the plan.

use super::offline_deploy;
use crate::operator_cli::finite::{Envelope, Failure};

/// A local host state with a pinned context and a listening operator socket, for laws that
/// play the host's side of the operator wire.
struct MockHost {
    _temp: tempfile::TempDir,
    root: std::path::PathBuf,
    code: std::path::PathBuf,
    pin: std::path::PathBuf,
    target: String,
    listener: std::os::unix::net::UnixListener,
    sock: std::path::PathBuf,
    hi: u64,
    lo: u64,
}

impl MockHost {
    fn new() -> Self {
        use std::{fs, os::unix::fs::PermissionsExt};
        let authority: u128 = 0x3333444455556666777788889999aaaa;
        let temp = crate::operator_cli::test_root::operator_test_root();
        let root = temp.path().to_owned();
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
        let target = crate::operator_cli::bounds::to_wire(&limits, policy, &state)
            .unwrap()
            .target;
        let sock = state.join("operator.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).unwrap();
        let pin = root.join("contexts.json");
        fs::write(
            &pin,
            serde_json::json!({
                "active": "test",
                "entries": {"test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{authority:032x}"),
                }},
            })
            .to_string(),
        )
        .unwrap();
        fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            code: root.join("code-store"),
            root,
            pin,
            target,
            listener,
            sock,
            hi: (authority >> 64) as u64,
            lo: authority as u64,
            _temp: temp,
        }
    }

    /// Store a recipe for the host's target that lists `inputs` prepared library digests,
    /// 32 bytes each, and return its digest.
    fn recipe(&self, name: &str, inputs: u64) -> hirsel_core_ids::ContentHash {
        use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
        use hirsel_core_ids::{ContentHash, DefPath};
        use hirsel_core_ir::{
            Identity,
            release_recipe::{Backend, Export, Launch, Recipe, Serve},
        };
        let path = format!("{name}@1/main/main");
        let recipe = Recipe {
            exports: vec![Export::serve(
                Identity::plain(DefPath::from_full(&path).unwrap()),
                ContentHash::default(),
                ContentHash::default(),
                Serve::Program,
            )],
            groups: vec![],
            inline_groups: vec![],
            packs: vec![],
            bodies: vec![],
            sources: Vec::new(),
            values: vec![],
            foreign_modules: vec![],
            foreign_archives: vec![],
            root_reaches_native: false,
            opaque_spawns: vec![],
            toolchain: vec![],
            prepared: (0..inputs)
                .map(|i| {
                    let mut digest = [0; 32];
                    digest[24..].copy_from_slice(&i.to_be_bytes());
                    ContentHash(digest)
                })
                .collect(),
            launch: Launch {
                backend: Backend::Cranelift,
                target: self.target.clone(),
                root_limit: 1,
                n_place: 1,
                exit_status: false,
                accepts_place_links: false,
                sizing: None,
                grants: vec![],
            },
        };
        CodeStore::new(&self.code)
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash
    }

    /// Write a Stack whose roots `(name, recipe)` each deploy an attested recipe.
    fn stack(&self, roots: &[(String, String)]) -> std::path::PathBuf {
        let members = roots
            .iter()
            .map(|(name, recipe)| {
                format!(
                    r#"("{name}", StackMember(role: Root, recipe: Some("{recipe}"), trusted: Some(true),
    package: Package(name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4",
        charge: ChargeV1, sources: [], dependencies: [],
        program: Some(Program(grants: Some([Clock]))), deploy: Some(Deploy(places: [])))))"#
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        let path = self.root.join("stack.hcfg");
        std::fs::write(&path, format!("pkg_v1.Stack(members: [{members}])")).unwrap();
        path
    }

    fn read_ask(socket: &mut std::os::unix::net::UnixStream) -> (crate::operator::Ask, usize) {
        use crate::launcher::session::Wire;
        use std::io::Read;
        let mut size = [0u8; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0u8; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        (crate::operator::Ask::decode(&body).unwrap(), body.len())
    }

    fn write_ans(socket: &mut std::os::unix::net::UnixStream, ans: crate::operator::Answer) {
        use crate::launcher::session::Wire;
        use std::io::Write;
        let bytes = ans.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    }

    /// The next connection's pinned ask, with the size of its pinned frame.
    fn accept(&self) -> (std::os::unix::net::UnixStream, crate::operator::Ask, usize) {
        self.try_accept()
            .expect("the client ended before its next operator request")
    }

    /// Accept the client's next request, or None when the connection is the client's
    /// [`MockHost::wake`] after it returned.
    fn try_accept(&self) -> Option<(std::os::unix::net::UnixStream, crate::operator::Ask, usize)> {
        use crate::launcher::session::Wire;
        use crate::operator::{Answer, Ask};
        use std::io::Read;
        let (mut socket, _) = self.listener.accept().unwrap();
        let mut size = [0u8; 4];
        if socket.read_exact(&mut size).is_err() {
            return None;
        }
        let mut body = vec![0u8; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        assert_eq!(Ask::decode(&body).unwrap(), Ask::Identify);
        Self::write_ans(&mut socket, Answer::Catalog(self.hi, self.lo));
        let (Ask::Pinned(hi, lo, inner), size) = Self::read_ask(&mut socket) else {
            panic!("expected Pinned");
        };
        assert_eq!((hi, lo), (self.hi, self.lo));
        Some((socket, Ask::decode(&inner).unwrap(), size))
    }

    /// Run `deploy` and then open and drop one connection, so a server blocked in
    /// [`MockHost::try_accept`] sees the client end instead of hanging.
    fn deploy_and_wake(
        &self,
        manifest: &std::path::Path,
        extra: &[&str],
    ) -> (Envelope, Result<(), Failure>) {
        let result = self.deploy(manifest, extra);
        drop(std::os::unix::net::UnixStream::connect(&self.sock));
        result
    }

    /// Answer the precondition read of a group at incarnation 5 with a predecessor.
    fn existing(&self, name: &str) {
        use crate::operator::{Answer, Ask, Precondition};
        let (mut socket, ask, _) = self.accept();
        assert_eq!(ask, Ask::ObserveGroup(name.into()));
        Self::write_ans(
            &mut socket,
            Answer::Precondition(Precondition {
                name: name.into(),
                generation: 5,
                predecessor: Some(1),
                assembly: vec![0x11; 32],
                store_id: None,
                policy_digest: vec![0x22; 32],
            }),
        );
    }

    fn deploy(
        &self,
        manifest: &std::path::Path,
        extra: &[&str],
    ) -> (Envelope, Result<(), Failure>) {
        use hirsel_cli_args::{Action, Invocation, parse};
        let args = [
            "deploy",
            manifest.to_str().unwrap(),
            "--code-store",
            self.code.to_str().unwrap(),
            "--context",
            self.pin.to_str().unwrap(),
            "--json",
        ];
        let Action::Invoke(Invocation::Deploy(req)) =
            parse(args.iter().chain(extra).map(|arg| (*arg).to_owned())).unwrap()
        else {
            panic!("expected deploy");
        };
        let mut env = Envelope::read("deploy");
        env.contract = crate::operator_cli::finite::ContractMode::Submit;
        let result = crate::operator_cli::submit::submit_for_test(req, &mut env);
        (env, result)
    }
}

#[test]
fn held_decision_reopens_the_pinned_recipe_under_current_limits() {
    use crate::operator_cli::{bounds, receipt::Inputs};
    use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
    use std::fs;

    let host = MockHost::new();
    let state = host.root.join("state");
    let (limits, policy) = crate::launcher::admit::read_envelope(&state).unwrap();
    let mut bounds = bounds::to_wire(&limits, policy, &state).unwrap();
    let root = host.recipe("hub", 0);
    let pin = host.recipe("child", 4);
    let manifest = host.root.join("stack.hcfg");
    fs::write(&manifest, format!(r#"pkg_v1.Stack(members: [
    ("hub", StackMember(role: Root, recipe: Some("{root}"), package: Package(
        name: "local/hub", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program()),
        deploy: Some(Deploy(places: [Class(param: "apps", code: Pinned("child"), children: 1, retire: Keep)])),
    ))),
    ("child", StackMember(role: Template, recipe: Some("{pin}"), package: Package(
        name: "local/child", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program()), deploy: Some(Deploy(places: [])),
    ))),
])"#)).unwrap();
    let inputs = Inputs {
        manifest,
        member: Some("hub".into()),
        code: Some(host.code.clone()),
        ..Default::default()
    };
    let store = CodeStore::new(&host.code);
    let template = store.path(ObjectKind::Recipe, pin);
    let size = fs::metadata(&template).unwrap().len();
    bounds.recipe_bytes = size;
    assert_eq!(
        inputs.reopen(&bounds, None).unwrap().upload.unwrap().root,
        root
    );
    bounds.recipe_bytes = size - 1;
    let refused = inputs.reopen(&bounds, None).err().unwrap();
    assert_eq!(refused.field(), Some("template"));
    assert!(refused.to_string().contains("Places `apps`"));

    bounds.recipe_bytes = size;
    fs::remove_file(&template).unwrap();
    fs::copy(store.path(ObjectKind::Recipe, root), &template).unwrap();
    let refused = inputs.reopen(&bounds, None).err().unwrap();
    assert_eq!(refused.field(), Some("template"));
}

/// Bug: a frame the client cannot send surfaced as `Unavailable`, exit 75, `retry: read`,
/// with effect `possible`, and `--plan --offline` reported `Planned` for the same Stack. Law:
/// a StackSave over `MAX_FRAME` is a permanent refusal that names the object and its size,
/// sends nothing, and the offline plan refuses it the same way. Every root's Begin carries
/// the whole Stack's desired plan, so a Stack of many roots crosses the cap with digests only.
#[test]
fn dogfood_stack_save_over_frame_is_a_permanent_refusal() {
    let host = MockHost::new();
    let recipe = host.recipe("app", 0).to_string();
    // 48 roots stay within the Stack's operation limit; each Registration carries 400 KB of
    // program arguments, so the StackSave crosses MAX_FRAME though every recipe is tiny.
    let names = (0..48).map(|i| format!("root{i:02}")).collect::<Vec<_>>();
    let arguments = format!(r#"deploy.arguments=["{}"]"#, "a".repeat(400_000));
    let manifest = host.stack(
        &names
            .iter()
            .map(|name| (name.clone(), recipe.clone()))
            .collect::<Vec<_>>(),
    );
    let refused = |mut env: Envelope, failure: Failure| {
        let error = serde_json::to_value(&failure.refusal).unwrap();
        env.fail(failure);
        assert_eq!(env.exit, 1, "{error}");
        assert_eq!(env.outcome.kind, "Refused");
        assert_eq!(
            env.outcome.effect,
            crate::operator_cli::finite::Effect::None
        );
        assert_eq!(error["code"], "frame_too_large");
        assert_eq!(error["retry"], serde_json::json!({"kind": "none"}));
        let detail = error["message"].as_str().unwrap();
        assert!(
            detail.contains("StackSave") && detail.contains("48 roots"),
            "{detail}"
        );
        let bytes: usize = detail
            .split(" is ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap();
        assert!(bytes > crate::operator::MAX_FRAME, "{detail}");
    };

    let offline = offline_deploy(&[
        manifest.to_str().unwrap(),
        "--code-store",
        host.code.to_str().unwrap(),
        "--set",
        &arguments,
    ]);
    let mut env = Envelope::read("deploy");
    env.set_outcome("Planned", crate::operator_cli::finite::Effect::None);
    refused(
        env,
        offline
            .err()
            .expect("--plan --offline refuses the StackSave frame"),
    );

    std::thread::scope(|scope| {
        use crate::operator::{Answer, Ask, Precondition};
        let client = scope.spawn(|| host.deploy_and_wake(&manifest, &["--set", &arguments]));
        let mut ended = false;
        for name in &names {
            let Some((mut socket, ask, _)) = host.try_accept() else {
                ended = true;
                break;
            };
            assert_eq!(ask, Ask::ObserveGroup(name.into()));
            MockHost::write_ans(
                &mut socket,
                Answer::Precondition(Precondition {
                    name: name.into(),
                    generation: 0,
                    predecessor: None,
                    assembly: vec![],
                    store_id: None,
                    policy_digest: vec![],
                }),
            );
        }
        // After its last precondition the refusing client only wakes the host.
        let sent = if ended {
            None
        } else {
            host.try_accept().map(|(_, ask, size)| {
                (
                    format!("{ask:?}").chars().take(80).collect::<String>(),
                    size,
                )
            })
        };
        let (env, result) = client.join().unwrap();
        assert!(
            sent.is_none(),
            "the client sent {sent:?} past its refusal: {result:?}"
        );
        refused(
            env,
            result.expect_err("the live deploy refuses the StackSave frame"),
        );
    });
}

/// Bug: StackSave inlined every root's whole recipe in one operator frame, so a Stack whose
/// recipes together pass `MAX_FRAME` could never deploy. Law: the Stack deploys, each recipe
/// is streamed only when the host asks for it and arrives byte-identical to the code store,
/// and a redeploy whose recipes the host already holds sends fewer bytes than one recipe.
#[test]
fn dogfood_stack_over_frame_uploads_recipes_on_demand() {
    use crate::{
        launcher::session::{Attempt, Group, Wire},
        operator::*,
    };
    use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
    use std::io::Read;

    let host = MockHost::new();
    // Two 9 MiB recipes: either fits the frame, together they do not.
    let roots = ["alpha", "beta"].map(|name| (name.to_owned(), host.recipe(name, 9 << 15)));
    let stored = roots.each_ref().map(|(_, root)| {
        let mut bytes = Vec::new();
        CodeStore::new(&host.code)
            .open(ObjectKind::Recipe, *root)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        bytes
    });
    assert!(stored.iter().map(Vec::len).sum::<usize>() > crate::operator::MAX_FRAME);
    let manifest = host.stack(
        &roots
            .each_ref()
            .map(|(name, root)| (name.clone(), root.to_string())),
    );

    // Serves one deploy and returns the recipe bytes the host received and every byte the
    // client sent. A host holding the recipes asks for none.
    let serve = |holds: bool| -> (usize, usize) {
        let (mut received, mut sent) = (0, 0);
        for (name, _) in &roots {
            host.existing(name);
        }
        let (mut socket, ask, size) = host.accept();
        sent += size;
        let Ask::StackSave(plan) = ask else {
            panic!("expected StackSave, got {ask:?}");
        };
        let receipts = plan
            .roots
            .iter()
            .map(|root| {
                let Ask::Begin(request, subject, ..) = Ask::decode(&root.begin).unwrap() else {
                    panic!("expected a Begin root");
                };
                StackReceipt {
                    name: subject.name,
                    request,
                    intent_digest: root.intent_digest.clone(),
                    held_digest: None,
                    approved_digest: None,
                    phase: None,
                    predecessor: None,
                    candidate: None,
                    selected: None,
                    readiness: StackReadiness::StackReady,
                    blocked: vec![],
                    job: None,
                    dispatch_failure: None,
                }
            })
            .collect();
        let revision = vec![0x55; 32];
        MockHost::write_ans(&mut socket, Answer::StackSaved(revision.clone()));
        let (mut socket, ask, size) = host.accept();
        sent += size;
        assert_eq!(ask, Ask::StackStatus(revision.clone()));
        MockHost::write_ans(&mut socket, Answer::StackStatus(revision, true, receipts));
        for _ in &roots {
            let (mut socket, ask, size) = host.accept();
            sent += size;
            let Ask::Begin(id, subject, BeginInput::Attested(digest), ..) = ask else {
                panic!("expected an attested Begin, got {ask:?}");
            };
            let i = roots
                .iter()
                .position(|(name, _)| *name == subject.name)
                .unwrap();
            assert_eq!(digest, roots[i].1.0);
            let attempt = Attempt { hi: 0, lo: 1 };
            if !holds {
                MockHost::write_ans(
                    &mut socket,
                    Answer::Need(
                        id.clone(),
                        attempt,
                        vec![Needed::Recipe(roots[i].1.0)],
                        true,
                    ),
                );
                let mut recipe = Vec::new();
                loop {
                    let (ask, size) = MockHost::read_ask(&mut socket);
                    sent += size;
                    match ask {
                        Ask::Data(d, a, chunk) if d == id && a == attempt => {
                            recipe.extend_from_slice(&chunk)
                        }
                        Ask::End(d, a) if d == id && a == attempt => break,
                        other => panic!("expected recipe Data or End, got {other:?}"),
                    }
                }
                assert!(recipe == stored[i], "recipe {i} arrived changed");
                received += recipe.len();
            }
            MockHost::write_ans(
                &mut socket,
                Answer::State(
                    id,
                    Principal::Uid(operator_uid()),
                    Group {
                        name: subject.name,
                        incarnation: 5,
                    },
                    Input::Attested(digest),
                    Phase::Installed(
                        2,
                        vec![0x99; 32],
                        Report {
                            pause: Pause::NotStarted,
                            fetch_ns: None,
                            assemble_ns: None,
                            preview: Preview::default(),
                        },
                    ),
                ),
            );
        }
        (received, sent)
    };
    std::thread::scope(|scope| {
        for holds in [false, true] {
            let client = scope.spawn(|| host.deploy_and_wake(&manifest, &["--wait"]));
            let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(holds)));
            let (received, sent) = match served {
                Ok(counts) => counts,
                Err(panic) => {
                    // Refuse the client's remaining connections until it wakes the host.
                    while host.try_accept().is_some() {}
                    eprintln!("client: {:?}", client.join().unwrap().1);
                    std::panic::resume_unwind(panic);
                }
            };
            let (env, result) = client.join().unwrap();
            result.unwrap();
            assert!(
                host.try_accept().is_none(),
                "the client sent more after its deploy"
            );
            assert_eq!(env.exit, 0);
            assert_eq!(env.outcome.kind, "StackSaved");
            if holds {
                assert_eq!(received, 0);
                assert!(sent < stored[0].len(), "the redeploy sent {sent} bytes");
            } else {
                assert_eq!(received, stored.iter().map(Vec::len).sum::<usize>());
            }
            eprintln!(
                "deploy (host holds recipes: {holds}): {received} recipe bytes, {sent} bytes sent"
            );
        }
    });
}

/// Bug: a StackSave the host refused before saving or starting any root (a `pitr_days` root
/// with no Fleet bucket, or with an unverified archive lifecycle) reported effect `possible`.
/// Law: the client sends the StackSave, reports the host's class as a refusal with effect
/// `none`, and sends nothing after it.
#[test]
fn stack_save_refusal_reports_no_effect() {
    use crate::operator::{Answer, Ask, Class};
    let host = MockHost::new();
    let recipe = host.recipe("app", 0).to_string();
    let names = ["control", "integrations"].map(str::to_owned);
    let manifest = host.stack(&names.each_ref().map(|name| (name.clone(), recipe.clone())));
    for (class, code) in [
        (Class::BucketRequired, "bucket_required"),
        (Class::LifecycleUnknown, "lifecycle_unknown"),
    ] {
        std::thread::scope(|scope| {
            let client = scope.spawn(|| host.deploy_and_wake(&manifest, &[]));
            for name in &names {
                host.existing(name);
            }
            let (mut socket, ask, _) = host.accept();
            assert!(matches!(ask, Ask::StackSave(_)), "{ask:?}");
            MockHost::write_ans(&mut socket, Answer::Error(class, "pitr_days root".into()));
            let (mut env, result) = client.join().unwrap();
            assert!(
                host.try_accept().is_none(),
                "the client sent more after its refusal"
            );
            let failure = result.expect_err("the host refused the StackSave");
            let error = serde_json::to_value(&failure.refusal).unwrap();
            env.fail(failure);
            assert_eq!(env.exit, 1, "{error}");
            assert_eq!(env.outcome.kind, "Refused");
            assert_eq!(
                env.outcome.effect,
                crate::operator_cli::finite::Effect::None
            );
            assert_eq!(error["code"], code);
            assert_eq!(error["retry"], serde_json::json!({"kind": "none"}));
        });
    }
}
