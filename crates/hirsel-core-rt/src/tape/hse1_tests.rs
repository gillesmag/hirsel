use super::*;
use hirsel_core_net::{SecretGrant, SecretPolicy};
use hirsel_rt_host::{
    host_file::{self, hirsel_core_hostfile_drop},
    secret::{
        Granted, Made, Origin, Secret,
        hse1::{
            hirsel_core_hse1_open, hirsel_core_hse1_open_chunk, hirsel_core_hse1_recipient,
            hirsel_core_hse1_seal, hirsel_core_hse1_seal_chunk,
        },
    },
};
use ring::digest;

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
