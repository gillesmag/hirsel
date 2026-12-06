use super::*;
use hirsel_core_net::{SecretGrant, SecretPolicy};
use hirsel_rt_host::{
    host_file,
    secret::{self, Granted, Made, Origin, Secret, key::*, ticket::*},
};

fn view(data: &[u8]) -> Buffer {
    Buffer {
        data: data.as_ptr().cast_mut(),
        len: data.len(),
        capacity: 0,
    }
}

fn output(data: &mut [u8]) -> Buffer {
    Buffer {
        data: data.as_mut_ptr(),
        len: 0,
        capacity: data.len(),
    }
}

#[test]
fn fleet_ticket_keys_and_psks_stay_off_tape() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let materials = [[0x45; 32], [0xb7; 32], [0x9a; 32], [0x82; 32]];
    for (i, policy) in ["wrap", "tls_ticket", "tls_psk(sha256)", "wrap mac"]
        .into_iter()
        .enumerate()
    {
        let path = dir.path().join(i.to_string());
        std::fs::write(&path, materials[i]).unwrap();
        run_grants(&mut h).secret_grants.push(
            SecretGrant::new(
                &format!("key{i}"),
                &format!("file:{}", path.display()),
                policy,
            )
            .unwrap(),
        );
    }
    let mut recorded = Vec::new();
    for mode in [Mode::Record, Mode::Replay] {
        in_task(mode == Mode::Record, &mut |ctx| unsafe {
            let (provider, handle) = store.dir();
            let dir = Inner { provider, handle };
            let input = match mode {
                Mode::Record => TapeInput::Record {
                    dir,
                    name: b"t",
                    header: &h,
                },
                Mode::Replay => TapeInput::Replay(ReplayInput::open(dir, b"t").unwrap()),
            };
            let (tape, _) = Tape::open_with_startup(REVISION, input, &expect()).unwrap();
            hirsel_rt_kernel::tasks::attach_tape(tape.group());
            let files = &mut *host_file::files(ctx);
            files.secret_mac_tape = Some(tape.secret_mac());
            let mut keys = Vec::new();
            for (i, grant) in secrets(&h).iter().enumerate() {
                let key = if mode == Mode::Record {
                    Granted::read(grant.clone(), i as u64).unwrap().secret
                } else {
                    Secret::new(
                        Origin::root(Made::Granted(i as u64)),
                        SecretPolicy::parse(&grant.policy).unwrap(),
                        None,
                        None,
                    )
                };
                keys.push(
                    files
                        .registry
                        .run_grants()
                        .secrets()
                        .lock()
                        .unwrap()
                        .register(key),
                );
            }
            let mut blob = [0; 160];
            let mut wrapped = output(&mut blob);
            assert_eq!(
                hirsel_core_secret_wrap(ctx, keys[0], keys[1], &mut wrapped, 0).error,
                IoError::OK
            );
            let narrowed = secret::hirsel_core_secret_narrow(ctx, keys[3], &view(b"wrap"), 4);
            assert_eq!(narrowed.error, IoError::OK);
            let mut denied_storage = [0; 160];
            let mut denied = output(&mut denied_storage);
            assert_eq!(
                hirsel_core_secret_wrap(ctx, narrowed.value, keys[1], &mut denied, 5)
                    .error
                    .tag,
                1
            );
            assert_eq!(denied.len, 0);
            assert_eq!(
                hirsel_core_secret_unwrap(ctx, narrowed.value, &wrapped, &view(b"tls_ticket"), 6)
                    .error
                    .tag,
                1
            );
            let key = hirsel_core_secret_unwrap(ctx, keys[0], &wrapped, &view(b"tls_ticket"), 1);
            assert_eq!(key.error, IoError::OK);
            let mut buffer = [0; 256];
            let mut wire = output(&mut buffer);
            let scope = view(b"alpha.test/h3");
            let meta = b"ticket metadata";
            assert_eq!(
                hirsel_core_secret_ticket_seal(
                    ctx,
                    key.value,
                    keys[2],
                    &scope,
                    &view(meta),
                    &mut wire,
                    2
                )
                .error,
                IoError::OK
            );
            let mut storage = [0; 32];
            let mut metadata = output(&mut storage);
            let psk =
                hirsel_core_secret_ticket_open(ctx, key.value, &wire, &scope, &mut metadata, 3);
            assert_eq!(psk.error, IoError::OK);
            assert_eq!(&storage[..metadata.len], meta);
            let psk = secret::resolve(ctx, psk.value);
            assert!(psk.origin.opaque());
            assert_eq!(psk.policy.text(), "tls_psk(sha256)");
            if mode == Mode::Record {
                assert_eq!(&psk.bytes.unwrap()[..], &materials[2]);
                recorded.extend_from_slice(&buffer[..wire.len]);
            } else {
                assert!(psk.bytes.is_none());
                assert_eq!(&buffer[..wire.len], recorded);
            }
            tape.end(&ending()).unwrap();
            files.secret_mac_tape = None;
        });
        if mode == Mode::Record {
            for (i, bytes) in materials.iter().enumerate() {
                assert!(!store.file().windows(bytes.len()).any(|part| part == bytes));
                std::fs::remove_file(dir.path().join(i.to_string())).unwrap();
            }
            let payloads = tape_frames(store.file())
                .into_iter()
                .filter_map(|frame| match frame {
                    Frame::Op {
                        op: MEDIA_CAPTURE,
                        out,
                        ..
                    } => Some(out.payload),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(payloads, [recorded.clone(), b"ticket metadata".to_vec()]);
        }
    }
}

#[test]
fn unwrap_provenance_replays_without_laundering() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let host_bytes = [0x53u8; 32];
    let path = dir.path().join("kek");
    std::fs::write(&path, host_bytes).unwrap();
    run_grants(&mut h)
        .secret_grants
        .push(SecretGrant::new("kek", &format!("file:{}", path.display()), "wrap").unwrap());
    let known_bytes = [0x11u8; 32];
    let crafted_opaque = hirsel_core_net::key_wrap::wrap_with_salt(
        &known_bytes,
        "wrap",
        &[0x22; 32],
        true,
        [0x44; 32],
    )
    .unwrap();
    let mut stored_known = Vec::new();
    let mut stored_opaque = Vec::new();
    for mode in [Mode::Record, Mode::Replay] {
        in_task(mode == Mode::Record, &mut |ctx| unsafe {
            let (provider, handle) = store.dir();
            let dir = Inner { provider, handle };
            let input = match mode {
                Mode::Record => TapeInput::Record {
                    dir,
                    name: b"t",
                    header: &h,
                },
                Mode::Replay => TapeInput::Replay(ReplayInput::open(dir, b"t").unwrap()),
            };
            let (tape, _) = Tape::open_with_startup(REVISION, input, &expect()).unwrap();
            hirsel_rt_kernel::tasks::attach_tape(tape.group());
            let files = &mut *host_file::files(ctx);
            files.secret_mac_tape = Some(tape.secret_mac());
            let host_secret = if mode == Mode::Record {
                Granted::read(secrets(&h)[0].clone(), 0).unwrap().secret
            } else {
                Secret::new(
                    Origin::root(Made::Granted(0)),
                    SecretPolicy::parse("wrap").unwrap(),
                    None,
                    None,
                )
            };
            let host_kek = files
                .registry
                .run_grants()
                .secrets()
                .lock()
                .unwrap()
                .register(host_secret);
            let mut raw = known_bytes;
            let known = secret::hirsel_core_secret_seal(ctx, &view(&mut raw), &view(b"wrap"), 1);
            assert_eq!(known.error, IoError::OK);

            let mut buf1 = [0u8; 160];
            let mut known_blob = output(&mut buf1);
            assert_eq!(
                hirsel_core_secret_wrap(ctx, host_kek, known.value, &mut known_blob, 2).error,
                IoError::OK
            );
            assert_eq!(buf1[0], 2);
            let mut buf2 = [0u8; 160];
            let mut opaque_blob = output(&mut buf2);
            assert_eq!(
                hirsel_core_secret_wrap(ctx, host_kek, host_kek, &mut opaque_blob, 3).error,
                IoError::OK
            );
            assert_eq!(buf2[0], 3);
            if mode == Mode::Record {
                stored_known = buf1[..known_blob.len].to_vec();
                stored_opaque = buf2[..opaque_blob.len].to_vec();
            } else {
                assert_eq!(&buf1[..known_blob.len], stored_known.as_slice());
                assert_eq!(&buf2[..opaque_blob.len], stored_opaque.as_slice());
            }

            let restored = hirsel_core_secret_unwrap(ctx, host_kek, &known_blob, &view(b"wrap"), 4);
            assert_eq!(restored.error, IoError::OK);
            let restored_s = secret::resolve(ctx, restored.value);
            assert!(!restored_s.origin.opaque());
            assert_eq!(restored_s.bytes.is_some(), mode == Mode::Record);

            let private = hirsel_core_secret_unwrap(ctx, host_kek, &opaque_blob, &view(b"wrap"), 5);
            assert_eq!(private.error, IoError::OK);
            let private_s = secret::resolve(ctx, private.value);
            assert!(private_s.origin.opaque());
            assert_eq!(private_s.bytes.is_some(), mode == Mode::Record);

            // Known-then-rewrapped KEK cannot wrap opaque secret.
            let mut probe = [0u8; 160];
            let mut probe_out = output(&mut probe);
            assert_eq!(
                hirsel_core_secret_wrap(ctx, restored.value, private.value, &mut probe_out, 6)
                    .error
                    .tag,
                1
            );
            // Guest-crafted opaque-tag blob under known-then-rewrapped KEK stays non-opaque.
            let crafted = hirsel_core_secret_unwrap(
                ctx,
                restored.value,
                &view(&crafted_opaque),
                &view(b"wrap"),
                7,
            );
            assert_eq!(crafted.error, IoError::OK);
            let crafted_s = secret::resolve(ctx, crafted.value);
            assert!(!crafted_s.origin.opaque());
            assert_eq!(crafted_s.bytes.is_some(), mode == Mode::Record);

            for handle in [
                crafted.value,
                private.value,
                restored.value,
                known.value,
                host_kek,
            ] {
                secret::hirsel_core_secret_drop(ctx, handle);
            }
            tape.end(&ending()).unwrap();
            files.secret_mac_tape = None;
        });
        if mode == Mode::Record {
            assert!(
                !store
                    .file()
                    .windows(host_bytes.len())
                    .any(|p| p == host_bytes)
            );
            std::fs::remove_file(&path).unwrap();
        }
    }
}
