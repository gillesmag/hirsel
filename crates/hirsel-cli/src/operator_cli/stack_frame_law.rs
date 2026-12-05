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
        let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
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

    /// Store a recipe for the host's target whose encoding carries `pad` bytes of export
    /// name, and return its digest.
    fn recipe(&self, name: &str, pad: usize) -> hirsel_core_ids::ContentHash {
        use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
        use hirsel_core_ids::{ContentHash, DefPath};
        use hirsel_core_ir::{
            Identity,
            release_recipe::{Backend, Export, Launch, Recipe, Serve},
        };
        let path = format!("{name}@1/main/{}", "m".repeat(pad.max(1)));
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
            values: vec![],
            foreign_modules: vec![],
            foreign_archives: vec![],
            toolchain: vec![],
            prepared: vec![],
            launch: Launch {
                backend: Backend::Cranelift,
                target: self.target.clone(),
                root_limit: 1,
                n_place: 1,
                exit_status: false,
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
    ) -> (Envelope<'static>, Result<(), Failure>) {
        let result = self.deploy(manifest, extra);
        drop(std::os::unix::net::UnixStream::connect(&self.sock));
        result
    }

    fn deploy(
        &self,
        manifest: &std::path::Path,
        extra: &[&str],
    ) -> (Envelope<'static>, Result<(), Failure>) {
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
        env.contract = "submit";
        let result = crate::operator_cli::submit::submit_for_test(req, &mut env);
        (env, result)
    }
}

/// Bug: a frame the client cannot send surfaced as `Unavailable`, exit 75, `retry: read`,
/// with effect `possible`, and `--plan --offline` reported `Planned` for the same Stack. Law:
/// a StackSave over `MAX_FRAME` is a permanent refusal that names the object and its size,
/// sends nothing, and the offline plan refuses it the same way. Every root's Begin carries
/// the whole Stack's desired plan, so a Stack of many roots crosses the cap with digests only.
#[test]
fn dogfood_stack_save_over_frame_is_a_permanent_refusal() {
    let host = MockHost::new();
    let recipe = host.recipe("app", 1).to_string();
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
    let refused = |mut env: Envelope<'static>, failure: Failure| {
        let error = serde_json::to_value(&failure).unwrap();
        env.fail(failure);
        assert_eq!(env.exit, 1, "{error}");
        assert_eq!(env.outcome["kind"], "Refused");
        assert_eq!(env.outcome["effect"], "none");
        assert_eq!(error["code"], "FrameTooLarge");
        assert_eq!(error["retry"], "none");
        let detail = error["detail"].as_str().unwrap();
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
    env.outcome = serde_json::json!({"kind": "Planned", "effect": "none"});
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
