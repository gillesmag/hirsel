use super::*;

#[test]
fn store_control_fences_wakes_without_resolving_the_old_image() {
    let mut rig = rig(&["touch old-ran
exec sleep 30"]);
    let addr = rig.bind();
    let work = rig.work();
    let control = role(Role::StoreControl(1));
    let attempt = vec![3; 16];
    let mut read = Writer(Vec::new());
    read.u64(11);
    read.u64(12);
    read.bytes(&[4; 32]);
    read.u32(1);
    read.u64(1 << 16);
    read.bytes(&[]);
    read.bool(false);
    read.u32(0);
    let mut opened = Vec::new();
    write_frame(
        &mut opened,
        &HostReply::Opened(PlaceReady {
            version: 5,
            store_hi: 11,
            store_lo: 12,
            release: vec![5; 32],
            ready_ns: 1,
            ingress_sockets: 0,
            read: read.0,
            describe: Vec::new(),
        }),
    )
    .unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let mut abort = Vec::new();
    write_frame(&mut abort, &HostCommand::Abort(attempt.clone(), None)).unwrap();
    fs::write(work.join("abort"), &abort).unwrap();
    let mut aborted = Vec::new();
    write_frame(&mut aborted, &HostReply::Aborted).unwrap();
    fs::write(work.join("aborted"), aborted).unwrap();
    let worker = work.join("store-control");
    fs::write(
        &worker,
        format!(
            r#"#!/bin/sh
set -eu
test -d /dev/fd/8
test -d /dev/fd/9
printf '%s' "$1" > control-input
cat opened
dd bs=1 count={} of=command 2>/dev/null
cmp command abort
cat aborted
"#,
            abort.len()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.store_control = Some(worker);
    let controlling = |assembly| {
        Request::Start(Launch {
            group: group(),
            assembly: vec![assembly; 32],
            args: Vec::new(),
            mode: Mode::StoreControl(
                1,
                StoreControl {
                    activation: 5,
                    store: (11, 12),
                    binding: [4; 32],
                    allowance: 32 << 20,
                    n_place: 1 << 16,
                    witness: None,
                    claim: Vec::new(),
                    horizon: Vec::new(),
                    recipe: Some([0x22; 32]),
                    opening_recipe: Some([0x11; 32]),
                },
            ),
            recording: None,
            assets: None,
            place: None,
            seat: None,
            memory: None,
        })
    };
    // Only assembly 0 is available. The control start must work even when the
    // launcher cannot resolve OLD, and must never start it when it is available.
    for assembly in [0, 255] {
        assert_eq!(
            rig.ask(controlling(assembly)),
            [Event::Launched(control.clone(), Phase::Started)]
        );
        rig.until(|events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &control))
        });
        let input = fs::read_to_string(work.join("control-input")).unwrap();
        // Two Some(byte-list) fields, in candidate-then-installed order.
        assert!(input.ends_with(&format!(
            "0100000020000000{}0100000020000000{}",
            "22".repeat(32),
            "11".repeat(32),
        )));
        let waiting = TcpStream::connect(addr).unwrap();
        rig.ask(Request::SelectServing(control.clone(), 1));
        assert_eq!(
            rig.ask(launch(0, Mode::Serving(2, serve(5, None)))),
            [Event::Refused(serving(2), Refusal::Held)]
        );
        let history = rig.ask(Request::Hello);
        assert!(
            history
                .iter()
                .any(|e| matches!(e, Event::Inventory(_, cold, _) if cold.is_empty()))
        );
        assert!(!work.join("old-ran").exists());
        drop(waiting);
        rig.ask(Request::Command(
            control.clone(),
            HostCommand::Abort(attempt.clone(), None),
        ));
        let end = rig.until(|events| ended(events, &control));
        assert!(
            end.iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Aborted) if c == &control))
        );
        assert!(end.iter().any(
            |e| matches!(e, Event::Ended(c, End {status: Status::Code(0), ..}) if c == &control)
        ));
        rig.ask(Request::Acknowledge(control.clone()));
    }
    assert_eq!(
        rig.ask(launch(0, Mode::Serving(2, serve(5, None)))),
        [Event::Launched(serving(2), Phase::Started)]
    );
    rig.ask(Request::Kill(serving(2)));
    rig.until(|events| ended(events, &serving(2)));
}

/// Seated Store-control and Install launches (9424 §3.2, §3.3, §7): a Store-control launch
/// (and an Install launch) with `place` and `seat` receives the seat rights on its rights
/// descriptor and `STATE/places/<P>/<I>/` as its working directory, and no group directory
/// is created under `STATE/groups/`.
#[test]
fn seated_store_control_and_install_receive_seat_rights_and_place_dir() {
    use hirsel_core_net::secret_rights::{
        FLEET_SEAT, SEAT_BUCKET, SEAT_CRED, SEAT_CRED_MATERIAL, SEAT_ENDPOINT, SEAT_NET,
        SEAT_PREFIX, SEAT_REGION, decode, label,
    };
    use std::os::unix::fs::MetadataExt;

    let mut rig = rig(&[""]);
    rig.bind();
    let state = rig.dir.path().join("state");
    let vault = crate::sealed_store::Vault::at(&state);
    vault
        .init(hirsel_core_net::host_envelope::public(&[77; 32]).unwrap())
        .unwrap();
    let recipient = vault.recipient().unwrap();
    let cred = br#"{"AccessKeyId":"AKIASTORECONTROL","SecretAccessKey":"secret-control-key","Token":"","Expiration":"never"}"#;
    let ciphertext =
        crate::sealed_store::encrypt(crate::sealed_store::FLEET_WORKER, 1, &recipient, cred)
            .unwrap();
    vault
        .install(crate::sealed_store::FLEET_WORKER, &ciphertext, false)
        .unwrap();
    rig.launcher.supervisor.bucket = super::super::seat::Credentials::resolve(
        Some(format!("sealed:{}", crate::sealed_store::FLEET_WORKER)),
        false,
        &state,
    )
    .unwrap();

    let out_dir = rig.dir.path().join("observed");
    fs::create_dir_all(&out_dir).unwrap();
    let ctrl_cwd = out_dir.join("ctrl-cwd");
    let ctrl_env = out_dir.join("ctrl-env");
    let ctrl_rights = out_dir.join("ctrl-rights");
    let worker = out_dir.join("store-control-seated");
    fs::write(
        &worker,
        format!(
            "#!/bin/sh\nset -eu\nstat -c '%d %i' . > '{}'\nprintf '%s' \"${{HIRSEL_SECRET_RIGHTS-unset}}\" > '{}'\ncat /dev/fd/3 > '{}'\n",
            ctrl_cwd.display(),
            ctrl_env.display(),
            ctrl_rights.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.store_control = Some(worker);

    let seat = Seat {
        endpoint: "http://127.0.0.1:9444".into(),
        region: "eu-central-1".into(),
        bucket: "fleet-bucket".into(),
        prefix: "place/77/".into(),
    };
    let control = role(Role::StoreControl(1));
    assert_eq!(
        rig.ask(Request::Start(Launch {
            group: group(),
            assembly: vec![0; 32],
            args: Vec::new(),
            mode: Mode::StoreControl(
                1,
                StoreControl {
                    activation: 5,
                    store: (11, 12),
                    binding: [4; 32],
                    allowance: 32 << 20,
                    n_place: 1 << 16,
                    witness: None,
                    claim: vec![9; 8],
                    horizon: Vec::new(),
                    recipe: None,
                    opening_recipe: None,
                },
            ),
            recording: None,
            assets: None,
            place: Some((77, 2)),
            seat: Some(seat.clone()),
            memory: None,
        })),
        [Event::Launched(control.clone(), Phase::Started)]
    );
    rig.until(|events| ended(events, &control));
    rig.ask(Request::Acknowledge(control));

    let place_dir = state.join("places/77/2");
    let meta = fs::symlink_metadata(&place_dir).unwrap();
    assert!(meta.is_dir());
    assert_eq!(
        fs::read_to_string(&ctrl_cwd).unwrap().trim(),
        format!("{} {}", meta.dev(), meta.ino())
    );
    assert!(
        !state.join("groups/g").exists(),
        "seated Store control must not create STATE/groups/g"
    );
    let env_val = fs::read_to_string(&ctrl_env).unwrap();
    assert!(
        env_val.ends_with(":3"),
        "expected HIRSEL_SECRET_RIGHTS on fd 3, got {env_val:?}"
    );
    let raw_rights = fs::read(&ctrl_rights).unwrap();
    let decoded = decode(&raw_rights).expect("valid encoded seat rights");
    let find = |field| {
        decoded
            .iter()
            .find(|r| r.label == label(FLEET_SEAT, field))
            .map(|r| r.material.as_slice())
    };
    assert_eq!(find(SEAT_ENDPOINT), Some(seat.endpoint.as_bytes()));
    assert_eq!(find(SEAT_REGION), Some(seat.region.as_bytes()));
    assert_eq!(find(SEAT_BUCKET), Some(seat.bucket.as_bytes()));
    assert_eq!(find(SEAT_PREFIX), Some(seat.prefix.as_bytes()));
    assert!(find(SEAT_NET).is_some());
    assert_eq!(find(SEAT_CRED), Some(b"sealed:fleet_bucket".as_slice()));
    assert_eq!(find(SEAT_CRED_MATERIAL), Some(cred.as_slice()));

    // Also verify Mode::Install receives seat rights and Place dir with no group dir created.
    let inst_cwd = out_dir.join("inst-cwd");
    let inst_rights = out_dir.join("inst-rights");
    fs::write(
        rig.dir.path().join("image-0"),
        format!(
            "#!/bin/sh\nset -eu\nstat -c '%d %i' . > '{}'\ncat /dev/fd/3 > '{}'\n",
            inst_cwd.display(),
            inst_rights.display(),
        ),
    )
    .unwrap();
    let install = role(Role::Install(2));
    assert_eq!(
        rig.ask(Request::Start(Launch {
            group: group(),
            assembly: vec![0; 32],
            args: vec!["app".into()],
            mode: Mode::Install(2, InstallKind::Genesis, Vec::new()),
            recording: None,
            assets: None,
            place: Some((77, 2)),
            seat: Some(seat.clone()),
            memory: None,
        })),
        [Event::Launched(install.clone(), Phase::Started)]
    );
    rig.until(|events| ended(events, &install));
    rig.ask(Request::Acknowledge(install));
    assert_eq!(
        fs::read_to_string(&inst_cwd).unwrap().trim(),
        format!("{} {}", meta.dev(), meta.ino())
    );
    assert!(!state.join("groups/g").exists());
    let inst_decoded = decode(&fs::read(&inst_rights).unwrap()).expect("install seat rights");
    assert_eq!(
        inst_decoded
            .iter()
            .find(|r| r.label == label(FLEET_SEAT, SEAT_CRED_MATERIAL))
            .map(|r| r.material.as_slice()),
        Some(cred.as_slice())
    );
}
