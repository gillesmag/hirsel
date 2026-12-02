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
    h.kind = KIND_RUN;
    let materials = [[0x45; 32], [0xb7; 32], [0x9a; 32], [0x82; 32]];
    for (i, policy) in ["wrap", "tls_ticket", "tls_psk(sha256)", "wrap mac"]
        .into_iter()
        .enumerate()
    {
        let path = dir.path().join(i.to_string());
        std::fs::write(&path, materials[i]).unwrap();
        h.secret_grants.push(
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
            for (i, grant) in h.secret_grants.iter().enumerate() {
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
