use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::{SecretGrant, SecretPolicy};
use hirsel_rt_host::{
    host_file::{self, hirsel_core_hostfile_drop},
    secret::{
        Granted, Made, Origin, Secret,
        hse1::{
            hirsel_core_hse1_open, hirsel_core_hse1_open_chunk, hirsel_core_hse1_recipient,
            hirsel_core_hse1_seal, hirsel_core_hse1_seal_chunk,
        },
        key::hirsel_core_secret_wrap,
    },
};
use hirsel_rt_kernel::steps;
use ring::digest;

const KEY_DENIED: u8 = 1;
const KEY_INVALID: u8 = 2;

fn view(data: &[u8]) -> Buffer {
    Buffer {
        data: data.as_ptr().cast_mut(),
        len: data.len(),
        capacity: 0,
    }
}

fn marshal_fields(commitment: Option<(&[u8; 48], &[u8; 48], &[u8; 48])>) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(5); // Chunks
    out.extend_from_slice(&9u64.to_be_bytes());
    out.extend_from_slice(&13u64.to_be_bytes());
    for part in [&b"dep"[..], &b"ten"[..], &b"ns"[..], &b"obj"[..]] {
        out.extend_from_slice(&(part.len() as u64).to_be_bytes());
        out.extend_from_slice(part);
    }
    if let Some((h, r, root)) = commitment {
        out.extend_from_slice(h);
        out.extend_from_slice(r);
        out.extend_from_slice(root);
    }
    out
}

fn sha384(parts: &[&[u8]]) -> [u8; 48] {
    let mut ctx = digest::Context::new(&digest::SHA384);
    for part in parts {
        ctx.update(part);
    }
    ctx.finish().as_ref().try_into().unwrap()
}

#[test]
fn hse1_seal_and_open_record_and_replay_without_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let seed: [u8; 64] = std::array::from_fn(|i| (i as u8).wrapping_add(7));
    let seed_path = dir.path().join("opener");
    std::fs::write(&seed_path, seed).unwrap();
    run_grants(&mut h).secret_grants.push(
        SecretGrant::new(
            "opener",
            &format!("file:{}", seed_path.display()),
            "store_restore",
        )
        .unwrap(),
    );
    let plain = b"chunked backup payload";
    let mut recorded_pub = Vec::new();
    let mut recorded_headers = Vec::new();
    let mut recorded_sealed = Vec::new();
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
            let secret = if mode == Mode::Record {
                Granted::read(secrets(&h)[0].clone(), 0).unwrap().secret
            } else {
                Secret::new(
                    Origin::root(Made::Granted(0)),
                    SecretPolicy::parse("store_restore").unwrap(),
                    None,
                    None,
                )
            };
            let key = files
                .registry
                .run_grants()
                .secrets()
                .lock()
                .unwrap()
                .register(secret);
            let random = files
                .registry
                .grant(hirsel_rt_host::secret::MAC_PROVIDER, 0);

            let mut pub_buf = [0u8; 1568];
            let mut pub_out = Buffer {
                data: pub_buf.as_mut_ptr(),
                len: 0,
                capacity: pub_buf.len(),
            };
            let got = hirsel_core_hse1_recipient(ctx, key, &mut pub_out, 1);
            assert_eq!(
                (got.status, got.error, got.value, pub_out.len),
                (0, IoError::OK, 1568, 1568)
            );

            let fields = marshal_fields(None);
            let bad_key = [0xffu8; 1568];
            let mut bad_headers = [0u8; 4096];
            let mut bad_out = Buffer {
                data: bad_headers.as_mut_ptr(),
                len: 0,
                capacity: bad_headers.len(),
            };
            let bad = hirsel_core_hse1_seal(
                ctx,
                &view(&fields),
                &view(&bad_key),
                plain.len() as u64,
                random,
                &mut bad_out,
                2,
            );
            assert_eq!(
                (bad.status, bad.error.tag, bad_out.len),
                (0, KEY_INVALID, 0)
            );

            let payer_before = (*ctx).current.available();
            let mut headers_buf = [0u8; 4096];
            let mut headers_out = Buffer {
                data: headers_buf.as_mut_ptr(),
                len: 0,
                capacity: headers_buf.len(),
            };
            let sealer = hirsel_core_hse1_seal(
                ctx,
                &view(&fields),
                &view(&pub_buf),
                plain.len() as u64,
                random,
                &mut headers_out,
                3,
            );
            assert_eq!((sealer.status, sealer.error), (0, IoError::OK));
            assert_eq!((*ctx).current.available(), payer_before - 512);

            let mut chunk_buf = vec![0u8; plain.len() + 16];
            chunk_buf[..plain.len()].copy_from_slice(plain);
            let mut chunk_io = Buffer {
                data: chunk_buf.as_mut_ptr(),
                len: plain.len(),
                capacity: chunk_buf.len(),
            };
            let sealed_chunk = hirsel_core_hse1_seal_chunk(ctx, sealer.value, &mut chunk_io, 4);
            assert_eq!(
                (sealed_chunk.status, sealed_chunk.error, chunk_io.len),
                (0, IoError::OK, plain.len() + 16)
            );
            hirsel_core_hostfile_drop(ctx, sealer.value);
            assert_eq!((*ctx).current.available(), payer_before);

            let headers_slice = &headers_buf[..headers_out.len];
            let sealed_slice = &chunk_buf[..chunk_io.len];
            if mode == Mode::Record {
                recorded_pub = pub_buf.to_vec();
                recorded_headers = headers_slice.to_vec();
                recorded_sealed = sealed_slice.to_vec();
            } else {
                assert_eq!(pub_buf.as_slice(), recorded_pub.as_slice());
                assert_eq!(headers_slice, recorded_headers.as_slice());
                assert_eq!(sealed_slice, recorded_sealed.as_slice());
            }

            // Open the sealed object and replay the open too.
            let h_end = headers_slice.len() - (8 + 2 + 1672 + 48);
            let d = sha384(&[b"hirsel sealed header v1", &headers_slice[..h_end]]);
            let r_digest = sha384(&[&headers_slice[h_end..]]);
            let root = sha384(&[&[0u8], &d, &0u64.to_be_bytes(), sealed_slice]);
            let open_fields = marshal_fields(Some((&d, &r_digest, &root)));
            let opening =
                hirsel_core_hse1_open(ctx, key, &view(&open_fields), &view(headers_slice), 5);
            assert_eq!((opening.status, opening.error), (0, IoError::OK));
            assert_eq!((*ctx).current.available(), payer_before - 66_048);

            let opened_chunk =
                hirsel_core_hse1_open_chunk(ctx, opening.value, 0, &view(&[]), &mut chunk_io, 6);
            assert_eq!(
                (opened_chunk.status, opened_chunk.error, chunk_io.len),
                (0, IoError::OK, plain.len())
            );
            assert_eq!(&chunk_buf[..chunk_io.len], plain);
            hirsel_core_hostfile_drop(ctx, opening.value);
            assert_eq!((*ctx).current.available(), payer_before);

            tape.end(&ending()).unwrap();
            files.secret_mac_tape = None;
        });
        if mode == Mode::Record {
            assert!(!store.file().windows(seed.len()).any(|w| w == seed));
            std::fs::remove_file(&seed_path).unwrap();
        }
    }
}

#[test]
fn hse1_open_chunk_denies_oversized_proof_before_work_and_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let seed: [u8; 64] = std::array::from_fn(|i| (i as u8).wrapping_add(19));
    let seed_path = dir.path().join("opener");
    std::fs::write(&seed_path, seed).unwrap();
    run_grants(&mut h).secret_grants.push(
        SecretGrant::new(
            "opener",
            &format!("file:{}", seed_path.display()),
            "store_restore",
        )
        .unwrap(),
    );
    let plain = b"oversized proof guard payload";
    in_task(true, &mut |ctx| unsafe {
        let (provider, handle) = store.dir();
        let dir = Inner { provider, handle };
        let input = TapeInput::Record {
            dir,
            name: b"oversized",
            header: &h,
        };
        let (tape, _) = Tape::open_with_startup(REVISION, input, &expect()).unwrap();
        hirsel_rt_kernel::tasks::attach_tape(tape.group());
        let files = &mut *host_file::files(ctx);
        files.secret_mac_tape = Some(tape.secret_mac());
        let secret = Granted::read(secrets(&h)[0].clone(), 0).unwrap().secret;
        let key = files
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap()
            .register(secret);
        let random = files
            .registry
            .grant(hirsel_rt_host::secret::MAC_PROVIDER, 0);

        let mut pub_buf = [0u8; 1568];
        let mut pub_out = Buffer {
            data: pub_buf.as_mut_ptr(),
            len: 0,
            capacity: pub_buf.len(),
        };
        assert_eq!(
            hirsel_core_hse1_recipient(ctx, key, &mut pub_out, 1).error,
            IoError::OK
        );

        let fields = marshal_fields(None);
        let mut headers_buf = [0u8; 4096];
        let mut headers_out = Buffer {
            data: headers_buf.as_mut_ptr(),
            len: 0,
            capacity: headers_buf.len(),
        };
        let sealer = hirsel_core_hse1_seal(
            ctx,
            &view(&fields),
            &view(&pub_buf),
            plain.len() as u64,
            random,
            &mut headers_out,
            2,
        );
        assert_eq!(sealer.error, IoError::OK);

        let mut chunk_buf = vec![0u8; plain.len() + 16];
        chunk_buf[..plain.len()].copy_from_slice(plain);
        let mut chunk_io = Buffer {
            data: chunk_buf.as_mut_ptr(),
            len: plain.len(),
            capacity: chunk_buf.len(),
        };
        assert_eq!(
            hirsel_core_hse1_seal_chunk(ctx, sealer.value, &mut chunk_io, 3).error,
            IoError::OK
        );
        hirsel_core_hostfile_drop(ctx, sealer.value);

        let headers_slice = &headers_buf[..headers_out.len];
        let sealed_slice = &chunk_buf[..chunk_io.len];
        let h_end = headers_slice.len() - (8 + 2 + 1672 + 48);
        let d = sha384(&[b"hirsel sealed header v1", &headers_slice[..h_end]]);
        let r_digest = sha384(&[&headers_slice[h_end..]]);
        let root = sha384(&[&[0u8], &d, &0u64.to_be_bytes(), sealed_slice]);
        let open_fields = marshal_fields(Some((&d, &r_digest, &root)));
        let opening = hirsel_core_hse1_open(ctx, key, &view(&open_fields), &view(headers_slice), 4);
        assert_eq!(opening.error, IoError::OK);

        // An 11-digest (528 B > 10 * 48 B) proof must be refused with Denied before
        // take_work / host allocation / tape issue, and must not poison the opening.
        assert!(steps::hirsel_core_step_enter(ctx, 1_000_000));
        let before = steps::remaining(&*ctx).unwrap();
        let oversized_proof = [0u8; 11 * 48];
        let refused = hirsel_core_hse1_open_chunk(
            ctx,
            opening.value,
            0,
            &view(&oversized_proof),
            &mut chunk_io,
            5,
        );
        let after = steps::remaining(&*ctx).unwrap();
        steps::leave(&mut *ctx);
        assert_eq!((refused.status, refused.error.tag), (0, KEY_DENIED));
        assert_eq!(
            before - after,
            0,
            "oversized proof must be denied before charging AEAD work steps"
        );
        assert_eq!(chunk_io.len, plain.len() + 16);

        let opened_chunk =
            hirsel_core_hse1_open_chunk(ctx, opening.value, 0, &view(&[]), &mut chunk_io, 6);
        assert_eq!(
            (opened_chunk.status, opened_chunk.error, chunk_io.len),
            (0, IoError::OK, plain.len())
        );
        assert_eq!(&chunk_buf[..chunk_io.len], plain);
        hirsel_core_hostfile_drop(ctx, opening.value);
        tape.end(&ending()).unwrap();
        files.secret_mac_tape = None;
    });
}

#[test]
fn secret_wrap_of_granted_store_restore_is_step_deterministic_on_replay() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::default();
    let mut h = header(REVISION);
    h.kind = TapeKind::Run(Grants::default());
    let kek_path = dir.path().join("kek");
    let opener_path = dir.path().join("opener");
    std::fs::write(&kek_path, [0x2a; 32]).unwrap();
    std::fs::write(&opener_path, [0x7b; 64]).unwrap();
    run_grants(&mut h)
        .secret_grants
        .push(SecretGrant::new("kek", &format!("file:{}", kek_path.display()), "wrap").unwrap());
    run_grants(&mut h).secret_grants.push(
        SecretGrant::new(
            "opener",
            &format!("file:{}", opener_path.display()),
            "store_restore",
        )
        .unwrap(),
    );
    let mut spent = [0u64; 2];
    let mut recorded_blob = Vec::new();
    for (slot, mode) in [Mode::Record, Mode::Replay].into_iter().enumerate() {
        in_task(mode == Mode::Record, &mut |ctx| unsafe {
            let (provider, handle) = store.dir();
            let dir = Inner { provider, handle };
            let input = match mode {
                Mode::Record => TapeInput::Record {
                    dir,
                    name: b"wrap-restore",
                    header: &h,
                },
                Mode::Replay => TapeInput::Replay(ReplayInput::open(dir, b"wrap-restore").unwrap()),
            };
            let (tape, _) = Tape::open_with_startup(REVISION, input, &expect()).unwrap();
            hirsel_rt_kernel::tasks::attach_tape(tape.group());
            let files = &mut *host_file::files(ctx);
            files.secret_mac_tape = Some(tape.secret_mac());
            let mut keys = Vec::new();
            for (i, grant) in secrets(&h).iter().enumerate() {
                let secret = if mode == Mode::Record {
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
                        .register(secret),
                );
            }
            let mut blob_buf = [0u8; 256];
            let mut wrapped = Buffer {
                data: blob_buf.as_mut_ptr(),
                len: 0,
                capacity: blob_buf.len(),
            };
            assert!(steps::hirsel_core_step_enter(ctx, 1_000_000));
            let before = steps::remaining(&*ctx).unwrap();
            let got = hirsel_core_secret_wrap(ctx, keys[0], keys[1], &mut wrapped, 1);
            let after = steps::remaining(&*ctx).unwrap();
            steps::leave(&mut *ctx);
            assert_eq!((got.status, got.error), (0, IoError::OK));
            assert!(wrapped.len > 0);
            spent[slot] = before - after;
            if mode == Mode::Record {
                recorded_blob = blob_buf[..wrapped.len].to_vec();
            } else {
                assert_eq!(&blob_buf[..wrapped.len], recorded_blob.as_slice());
            }
            tape.end(&ending()).unwrap();
            files.secret_mac_tape = None;
        });
        if mode == Mode::Record {
            std::fs::remove_file(&kek_path).unwrap();
            std::fs::remove_file(&opener_path).unwrap();
        }
    }
    assert_eq!(spent[0], table::AEAD.steps(64));
    assert_eq!(
        spent[0], spent[1],
        "record vs replay step count diverged for granted store_restore wrap"
    );
}
