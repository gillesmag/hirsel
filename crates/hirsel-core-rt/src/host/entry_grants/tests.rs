use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ids::launch::Metadata;
use hirsel_core_ids::launch::READ_ONLY_DIR_PREFIX;
use hirsel_core_net::{LaunchBinding, LaunchParameter, LaunchPlan, MaskedGrant};
use std::io;
use std::os::unix::net::UnixStream;

fn open(workdir: &std::path::Path, plan: &LaunchPlan) -> Result<(), io::ErrorKind> {
    let scope = ExecutionScope {
        workdir: std::fs::File::open(workdir).unwrap().into(),
        assets: None,
        args: Vec::new(),
        launch: Metadata::source("test", 1, false),
        stdout: None,
        stderr: None,
        serving: None,
    };
    match ExecutionGrants::open(plan, scope) {
        Ok(_) => Ok(()),
        Err(ExecutionRefusal::Startup(error)) => Err(error.kind()),
        Err(other) => panic!("{other:?}"),
    }
}

/// A relative designation resolves in the Execution's workdir, never in
/// the process's working directory.
#[test]
fn relative_directories_resolve_in_each_workdir() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(first.path().join("seen")).unwrap();
    let slots = [format!("{READ_ONLY_DIR_PREFIX}seen"), "made".into()];
    let plan = LaunchPlan {
        parameters: slots
            .into_iter()
            .enumerate()
            .map(|(index, slot)| LaunchParameter {
                index: index as u64,
                name: format!("dir{index}"),
                binding: LaunchBinding::Dir(Some(slot)),
            })
            .collect(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    assert_eq!(open(first.path(), &plan), Ok(()));
    assert!(first.path().join("made").is_dir());
    // The read-only directory exists only in the first workdir.
    assert_eq!(open(second.path(), &plan), Err(io::ErrorKind::NotFound));
    assert!(!second.path().join("made").exists());
    std::fs::create_dir(second.path().join("seen")).unwrap();
    assert_eq!(open(second.path(), &plan), Ok(()));
    assert!(second.path().join("made").is_dir());
}

#[test]
fn packed_directory_store_keeps_xdg_grants_in_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let scratch = dir.path().join("scratch");
    let outside = dir.path().join("outside");
    for path in [&store, &scratch, &outside] {
        std::fs::create_dir(path).unwrap();
    }
    let plan = LaunchPlan {
        parameters: ["live", "\0xdg-state:app"]
            .into_iter()
            .enumerate()
            .map(|(index, slot)| LaunchParameter {
                index: index as u64,
                name: format!("dir{index}"),
                binding: LaunchBinding::Dir(Some(slot.into())),
            })
            .collect(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    let start = || {
        let ((front, _f), (control, _c)) =
            (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
        let store = std::fs::File::open(&store).unwrap();
        ExecutionGrants::open_serving(
            &plan,
            ExecutionScope {
                workdir: store.try_clone().unwrap().into(),
                assets: None,
                args: Vec::new(),
                launch: Metadata::source("test", 1, false),
                stdout: None,
                stderr: None,
                serving: Some(ServingScope {
                    front,
                    control,
                    places: None,
                    scratch: scratch.clone(),
                }),
            },
            None,
            Default::default(),
            Some(store.into()),
            Default::default(),
        )
    };

    start().unwrap();
    let granted = scratch.join(".xdg/state/app");
    assert!(granted.is_dir());
    assert!(!store.join(".xdg").exists());
    std::fs::remove_dir(&granted).unwrap();
    std::os::unix::fs::symlink(&outside, &granted).unwrap();
    assert!(matches!(start(), Err(ExecutionRefusal::Startup(_))));
    assert!(std::fs::read_dir(outside).unwrap().next().is_none());
}

fn serve(plan: &LaunchPlan, places: bool) -> Result<(), ExecutionRefusal> {
    let dir = tempfile::tempdir().unwrap();
    let ((front, _f), (control, _c)) = (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
    let (stream, _p) = UnixStream::pair().unwrap();
    let scope = ExecutionScope {
        workdir: std::fs::File::open(dir.path()).unwrap().into(),
        assets: None,
        args: Vec::new(),
        launch: Metadata::source("test", 1, false),
        stdout: None,
        stderr: None,
        serving: Some(ServingScope {
            front,
            control,
            places: places.then_some(stream),
            scratch: dir.path().into(),
        }),
    };
    ExecutionGrants::open(plan, scope).map(drop)
}

#[test]
fn serving_grants_refuse_process_only_parameters_and_sockets() {
    let mut plan = LaunchPlan {
        parameters: vec![LaunchParameter {
            index: 0,
            name: "grant".into(),
            binding: LaunchBinding::Masked {
                kind: MaskedGrant::Handover,
                granted: false,
            },
        }],
        net_rules: vec![],
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    let refused = |plan: &LaunchPlan, kind: GrantKind| {
        assert!(matches!(serve(plan, false), Err(ExecutionRefusal::Kind(k)) if k == kind as u8));
    };
    refused(&plan, GrantKind::Handover);
    plan.parameters[0].binding = LaunchBinding::Cores(Some(1));
    refused(&plan, GrantKind::Cores);
    plan.parameters[0].binding = LaunchBinding::Masked {
        kind: MaskedGrant::Net,
        granted: true,
    };
    for rule in [
        "UdpBind 127.0.0.0/8 0-65535",
        "UnixConnect peer service.sock",
    ] {
        plan.net_rules = vec![hirsel_core_net::GrantRule::parse(rule).unwrap()];
        refused(&plan, GrantKind::Net);
    }
    plan.net_rules =
        vec![hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 443-443").unwrap()];
    serve(&plan, false).unwrap();
}

/// A packed Hub's `Places` grant is served from the `places` stream its start
/// carries, as a dedicated child's is from `HIRSEL_PLACES`: without the stream the
/// grant has no service, and a stream the plan does not take is refused.
#[test]
fn a_packed_places_grant_takes_the_stream_of_its_start() {
    let plan = |binding| LaunchPlan {
        parameters: vec![LaunchParameter {
            index: 0,
            name: "rooms".into(),
            binding,
        }],
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    assert!(serve(&plan(LaunchBinding::Places), true).is_ok());
    assert!(serve(&plan(LaunchBinding::Places), false).is_err());
    let bare = LaunchPlan {
        parameters: Vec::new(),
        ..plan(LaunchBinding::Places)
    };
    assert!(serve(&bare, true).is_err());
    // HC-6: a closure that accepts same-host links takes the stream without a grant.
    let accepting = LaunchPlan {
        accepts_place_links: true,
        ..bare
    };
    assert!(serve(&accepting, true).is_ok());
}

#[test]
fn application_grants_cannot_cover_the_launcher_or_operator() {
    use hirsel_test_platform::process;
    use std::os::unix::{fs::symlink, net::UnixListener};
    use std::path::Path;
    const CHILD: &str = "HIRSEL_PRIVATE_GRANTS_LAW";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let work = state.join("groups/app");
        std::fs::create_dir_all(&work).unwrap();
        let op = root.path().join("control/socket");
        std::fs::create_dir(op.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&op).unwrap();
        #[expect(
            clippy::disallowed_methods,
            reason = "the test gives a temporary socket a second name without publishing durable state"
        )]
        std::fs::hard_link(&op, work.join("alias.sock")).unwrap();
        symlink(&state, work.join("state-alias")).unwrap();
        symlink(op.parent().unwrap(), work.join("control-alias")).unwrap();
        let mut child = process::command();
        child
            .env(CHILD, root.path())
            .env("HIRSEL_LAUNCHER_PRIVATE_STATE", &state)
            .env("HIRSEL_LAUNCHER_OPERATOR_SOCKET", &op);
        process::run_exactly(
            child,
            "host::entry_grants::tests::application_grants_cannot_cover_the_launcher_or_operator",
        );
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        return;
    };
    let root = Path::new(&root);
    let work = root.join("state/groups/app");
    let private = hirsel_rt_host::os::launcher_paths::LauncherPaths {
        state: root.join("state"),
        operator: root.join("control/socket"),
    };
    let check = |plan: &LaunchPlan| {
        let admitted = private.check_plan(plan, &work).map_err(|why| why.kind());
        let installed = open(&work, plan);
        assert_eq!(
            admitted, installed,
            "admission and grant installation disagree"
        );
        installed
    };
    let mut plan = LaunchPlan {
        parameters: Vec::new(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    let dir = |path: &str| LaunchParameter {
        index: 0,
        name: "dir".into(),
        binding: LaunchBinding::Dir(Some(path.into())),
    };
    plan.parameters = vec![dir(".")];
    assert_eq!(check(&plan), Ok(()));
    for path in [
        root.to_str().unwrap(),
        "state-alias",
        "control-alias",
        root.join("state/new").to_str().unwrap(),
    ] {
        plan.parameters = vec![dir(path)];
        assert_eq!(check(&plan), Err(io::ErrorKind::PermissionDenied), "{path}");
    }
    assert!(!root.join("state/new").exists());
    plan.parameters = vec![LaunchParameter {
        index: 0,
        name: "net".into(),
        binding: LaunchBinding::Masked {
            kind: MaskedGrant::Net,
            granted: true,
        },
    }];
    let mut grant = |base: &Path, path: &str| {
        let grants = hirsel_core_net::NetGrant::parse([
            format!("UnixRoot control {}", base.display()),
            format!("UnixConnect control {path}"),
        ])
        .unwrap();
        plan.net_rules = grants.rules;
        plan.unix_roots = grants.roots;
        check(&plan)
    };
    assert_eq!(grant(Path::new("."), "peer.sock"), Ok(()));
    assert_eq!(
        grant(Path::new("."), "alias.sock"),
        Err(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        grant(&work.join("control-alias"), "socket"),
        Err(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        grant(&work.join("state-alias"), "operator.sock"),
        Err(io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn management_replies_keep_their_shapes() -> std::io::Result<()> {
    hirsel_rt_host::places::check_management_reply_shapes()
}

#[test]
fn cut_surfaces_refuse_under_recording_before_send() -> std::io::Result<()> {
    hirsel_rt_host::places::check_cut_recording_refusal(crate::tape::test_taped_provider())
}

#[test]
fn numbered_places_answers_route_by_id_within_the_window() -> std::io::Result<()> {
    hirsel_rt_host::places::check_numbered_exchanges()
}

#[test]
fn cancelled_management_withdraws_unsent_and_drains_in_flight() -> std::io::Result<()> {
    hirsel_rt_host::places::check_cancelled_management_withdraws_unsent_and_drains_in_flight()
}

#[test]
fn link_answers_and_offers_carry_their_carriers() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_carriers()
}

#[test]
fn dropped_tier0_offer_answers_gone_immediately() -> std::io::Result<()> {
    hirsel_rt_host::places::check_dropped_tier0_offer_answers_gone()
}

#[test]
fn link_ops_225_to_228_translate_frame_gate_and_sequence_ordinals() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_ops_225_to_228()
}

#[test]
fn split_hub_tier1_carriers_cross_the_relay_and_unclaimed_ones_close() -> std::io::Result<()> {
    hirsel_rt_host::places::check_split_hub_tier1_relay()
}

#[test]
fn link_send_parks_wakes_rejects_second_and_cancels_cleanly() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_send_parking_and_cancel()
}

#[test]
fn link_ops_225_to_228_refuse_under_recording_before_side_effect() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_ops_recording_refusal(crate::tape::test_taped_provider())
}

#[test]
fn link_close_both_signals_gone_and_frees_slot() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_close_both()
}

#[test]
fn link_close_split_half_preserves_other_direction_and_frees_on_second_half() -> std::io::Result<()>
{
    hirsel_rt_host::places::check_link_close_split_half()
}

#[test]
fn link_close_is_idempotent_on_closed_and_unknown_ordinals() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_close_idempotent_and_unknown()
}

#[test]
fn link_close_is_noop_under_recording() -> std::io::Result<()> {
    hirsel_rt_host::places::check_link_close_recording_noop(crate::tape::test_taped_provider())
}

#[test]
fn accept_only_run_accepts_inbound_links_and_non_accepting_refuses() -> std::io::Result<()> {
    use hirsel_core_ids::launch::exchange::{Carrier, Exchange, LinkKind, LinkSource, Message};
    use hirsel_rt_host::places::{hirsel_core_place_link_accept, hirsel_core_place_link_send};
    use hirsel_rt_kernel::{
        Context,
        process::{Config, MainResult, View, run_contained},
        provider::{Buffer, IoError},
    };
    use std::io::Write;
    use std::num::NonZeroU64;

    let open_serving_plan = |accepts_place_links: bool, places: Option<UnixStream>| {
        let dir = tempfile::tempdir().unwrap();
        let ((front, _f), (control, _c)) =
            (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
        let plan = LaunchPlan {
            parameters: Vec::new(),
            net_rules: Vec::new(),
            unix_roots: Default::default(),
            env_patterns: None,
            root_limit: 1 << 20,
            place_allowance: None,
            accepts_place_links,
            target: "test".into(),
        };
        let scope = ExecutionScope {
            workdir: std::fs::File::open(dir.path()).unwrap().into(),
            assets: None,
            args: Vec::new(),
            launch: Metadata::source("test", 1, false).with_serving_generation(1),
            stdout: None,
            stderr: None,
            serving: Some(ServingScope {
                front,
                control,
                places,
                scratch: dir.path().into(),
            }),
        };
        (dir, ExecutionGrants::open(&plan, scope))
    };

    // 1. Accept-only run (`accepts_place_links: true`, no Places/Hub/ChildCall grant)
    //    succeeds on op 228, can send on the accepted ordinal via op 226, refuses under
    //    recording (`DYNAMIC_GRANT` Args -> Unavailable 5) without consuming the offer,
    //    and observes Gone (3) once the peer closes.
    let (stream, mut peer) = UnixStream::pair()?;
    let (_dir_ok, grants_ok) = open_serving_plan(true, Some(stream));
    let grants_ok = grants_ok.expect("accept-only run admits places stream");
    let config_ok = grants_ok.config();

    let offer = Exchange {
        id: NonZeroU64::new(1).unwrap(),
        message: Message::Offer {
            kind: LinkKind::Wire,
            carrier: Carrier::Tier0(*b"accept-only-tok!"),
            registration: 77,
            source: LinkSource::Host,
        },
    }
    .encode()
    .unwrap();
    peer.write_all(&offer)?;
    drop(peer);

    unsafe extern "C" fn accept_only_entry(
        context: *mut Context,
        _config: *const Config,
        _result: *mut MainResult,
    ) -> u8 {
        let mut out = Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        // Recording Args (`DYNAMIC_GRANT`) must fail closed with Unavailable (5)
        // without consuming the queued offer.
        let rec = unsafe {
            hirsel_core_place_link_accept(
                context,
                hirsel_rt_host::host_file::DYNAMIC_GRANT | 1,
                1 << 16,
                &raw mut out,
                0,
            )
        };
        assert_eq!((rec.status, rec.error, rec.value), (0, IoError::OK, 5));
        assert_eq!(out.len, 0);

        // Live accept takes the queued offer -> ordinal 1, Wire, registration 77, Source::Host.
        let acc = unsafe { hirsel_core_place_link_accept(context, 0, 1 << 16, &raw mut out, 0) };
        assert_eq!((acc.status, acc.error, acc.value), (0, IoError::OK, 0));
        let bytes = unsafe { std::slice::from_raw_parts(out.data, out.len) };
        assert_eq!(bytes.len(), 8 + 1 + 8 + 1);
        let ordinal = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        assert_eq!(ordinal, 1);
        assert_eq!(bytes[8], LinkKind::Wire as u8);
        assert_eq!(u64::from_le_bytes(bytes[9..17].try_into().unwrap()), 77);
        assert_eq!(bytes[17], 2); // Source::Host

        // Op 226 resolves the accepted ordinal through the same accept-only attachment.
        let payload = b"hello";
        let frame = View {
            data: payload.as_ptr(),
            len: payload.len(),
        };
        let sent = unsafe { hirsel_core_place_link_send(context, ordinal, &raw const frame, 0) };
        assert_eq!((sent.status, sent.error, sent.value), (0, IoError::OK, 0));

        // Peer closed after the offer -> next accept answers Gone (3).
        let mut eof = Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        let gone = unsafe { hirsel_core_place_link_accept(context, 0, 1 << 16, &raw mut eof, 0) };
        assert_eq!((gone.status, gone.error, gone.value), (0, IoError::OK, 3));
        0
    }

    assert_eq!(
        unsafe { run_contained(&config_ok, accept_only_entry) },
        Ok(0)
    );

    // 2. A run without `accepts_place_links` refuses the places stream at open, and
    //    without a stream refuses op 228 with Unavailable (5).
    let (unused_stream, _unused_peer) = UnixStream::pair()?;
    let (_dir_refused, refused) = open_serving_plan(false, Some(unused_stream));
    assert!(refused.is_err());

    let (_dir_no, grants_no) = open_serving_plan(false, None);
    let grants_no = grants_no.expect("non-accepting run opens without places stream");
    let config_no = grants_no.config();

    unsafe extern "C" fn non_accepting_entry(
        context: *mut Context,
        _config: *const Config,
        _result: *mut MainResult,
    ) -> u8 {
        let mut out = Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        let outcome =
            unsafe { hirsel_core_place_link_accept(context, 0, 1 << 16, &raw mut out, 0) };
        assert_eq!(
            (outcome.status, outcome.error, outcome.value),
            (0, IoError::OK, 5)
        );
        assert_eq!(out.len, 0);
        0
    }

    assert_eq!(
        unsafe { run_contained(&config_no, non_accepting_entry) },
        Ok(0)
    );
    Ok(())
}

#[test]
fn packed_starts_bind_only_their_own_typed_entry_rights() {
    use hirsel_core_net::{CredGrant, SecretGrant, secret_rights::*};
    use hirsel_rt_host::secret::rights::EntryRights;
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let plan = LaunchPlan {
        parameters: vec![
            LaunchParameter {
                name: "key".into(),
                index: 0,
                binding: LaunchBinding::Secret(Some(
                    SecretGrant::new("key", "sealed:app", "tls_serve").unwrap(),
                )),
            },
            LaunchParameter {
                name: "environment_key".into(),
                index: 1,
                binding: LaunchBinding::Secret(Some(
                    SecretGrant::new("environment_key", "env:PATH", "tls_serve").unwrap(),
                )),
            },
            LaunchParameter {
                name: "aws".into(),
                index: 0,
                binding: LaunchBinding::Cred(Some(
                    CredGrant::new("aws", "sealed:app_aws", "kdf").unwrap(),
                )),
            },
        ],
        net_rules: vec![],
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        accepts_place_links: false,
        target: "test".into(),
    };
    let start = |byte: u8, cred_index| {
        let records = [
            SecretRight {
                label: label(ENTRY_SECRET, 0),
                policy: "tls_serve".into(),
                material: vec![byte; 32].into(),
            },
            SecretRight {
                label: label(ENTRY_SECRET, 1),
                policy: "tls_serve".into(),
                material: vec![byte + 1; 32].into(),
            },
            SecretRight {
                label: label(ENTRY_CRED, cred_index),
                policy: "kdf".into(),
                material: b"fixture credential".to_vec().into(),
            },
        ];
        let (reader, writer) = pipe().unwrap();
        std::fs::File::from(writer)
            .write_all(&encode(&records).unwrap())
            .unwrap();
        let (entries, seat) = EntryRights::receive(reader, false).unwrap();
        let scope = ExecutionScope {
            workdir: std::fs::File::open(dir.path()).unwrap().into(),
            assets: None,
            args: vec![],
            launch: Metadata::source("test", 1, false),
            stdout: None,
            stderr: None,
            serving: None,
        };
        ExecutionGrants::open_serving(&plan, scope, seat, Default::default(), None, entries)
    };
    let first = start(17, 0).unwrap();
    assert!(
        matches!(start(51, 1), Err(ExecutionRefusal::Startup(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    let second = start(34, 0).unwrap();
    for (grants, expected) in [(&first, 17), (&second, 34)] {
        let config = grants.config();
        // SAFETY: the live Execution owns these published grant handles.
        let table =
            unsafe { std::slice::from_raw_parts(config.capabilities, config.capabilities_len) };
        let mut secrets = table.iter().filter(|row| row.is(GrantKind::Secret));
        assert!(table.iter().any(|row| row.is(GrantKind::Cred)));
        for material in [expected, expected + 1] {
            let row = secrets.next().unwrap();
            let secret = unsafe { &*(row.handle as *const hirsel_rt_host::secret::Granted) };
            assert_eq!(&secret.secret.bytes.as_ref().unwrap()[..], &[material; 32]);
        }
    }
}
