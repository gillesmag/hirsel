//! TLS-8 PC9's SFrame case: a send import of granted bytes, a frame sealed one ratchet
//! step on, and the same bytes imported again, recorded and replayed without the key.
use super::*;
use hirsel_core_net::{SecretGrant, SecretPolicy};
use hirsel_rt_host::{
    host_file,
    media::{
        hirsel_core_media_drop, hirsel_core_packet_seal_into, hirsel_core_schedule_import_sframe,
        hirsel_core_schedule_sframe_sealer,
    },
    secret::{Granted, MAC_PROVIDER, Made, Origin, Secret},
};

const BASE: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
// Python hmac and cryptography over RFC 9605 sections 4.4.2 and 5.1 for the base key
// 00..0f: base_key[1], then KID 5's sframe_key and sframe_salt under it, and "hirsel"
// sealed at CTR 0 under header 50 (TLS-8 PC12's step-1 frame).
const STEP_ONE: &str = "fb75d8d5782da6c6cbf18ac43eca5da9e47f7e6ac7926a78e486226bd2af0f87";
const KID5_KEY: &str = "1a765b572a4d410c6e91d0a59721cb29";
const KID5_SALT: &str = "9cb0edc9894e388a4588bbfe";
const FRAME: &str = "501779b9607a5841322c5952a56cb455d5803b545e1d1b";

fn view(bytes: &[u8]) -> Buffer {
    Buffer {
        data: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
        capacity: bytes.len(),
    }
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn sframe_send_import_replays_without_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("base");
    std::fs::write(&path, BASE).unwrap();
    // Two grants of one file: equal bytes, so the second send import is the registry's Spent.
    let policy = "sframe_import(send,4,2)";
    let grants = ["first", "again"]
        .map(|name| SecretGrant::new(name, &format!("file:{}", path.display()), policy).unwrap());
    let mut header = header(REVISION);
    header.kind = TapeKind::Run(Grants::default());
    run_grants(&mut header).secret_grants.extend(grants.clone());
    let mut store = Store::default();
    let mut outcomes = Vec::new();

    for mode in [Mode::Record, Mode::Replay] {
        let mut seen = Vec::new();
        in_task(mode == Mode::Record, &mut |context| {
            // SAFETY: this task pins the store and every carrier through each synchronous call.
            unsafe {
                let (provider, handle) = store.dir();
                let dir = Inner { provider, handle };
                let input = match mode {
                    Mode::Record => TapeInput::Record {
                        dir,
                        name: b"t",
                        header: &header,
                    },
                    Mode::Replay => TapeInput::Replay(ReplayInput::open(dir, b"t").unwrap()),
                };
                let (tape, startup) = Tape::open_with_startup(REVISION, input, &expect()).unwrap();
                hirsel_rt_kernel::tasks::attach_tape(tape.group());
                (*host_file::files(context)).secret_mac_tape = Some(tape.secret_mac());
                let [first, again] = grants.each_ref().map(|grant| {
                    let (_, handle) = tape
                        .on_tape(format::BareGrant::Secret, (MAC_PROVIDER, 0))
                        .unwrap();
                    let ordinal = ordinal_of(handle) as u64;
                    let secret = if mode == Mode::Record {
                        let mut secret = Granted::read(grant.clone(), 0).unwrap().secret;
                        secret.origin = Origin::root(Made::Granted(ordinal));
                        secret
                    } else {
                        let saved = startup
                            .grants
                            .secret_grants
                            .iter()
                            .find(|saved| saved.parameter == grant.parameter)
                            .unwrap();
                        Secret::new(
                            Origin::root(Made::Granted(ordinal)),
                            SecretPolicy::parse(&saved.policy).unwrap(),
                            None,
                            None,
                        )
                    };
                    (*host_file::files(context))
                        .registry
                        .run_grants()
                        .secrets()
                        .lock()
                        .unwrap()
                        .register(secret)
                });
                let alias = hirsel_rt_host::secret::hirsel_core_secret_share(context, first);
                let schedule = hirsel_core_schedule_import_sframe(context, 0, first, 10);
                assert_eq!(schedule.error, IoError::OK);
                let spent_alias = hirsel_core_schedule_import_sframe(context, 0, alias, 10);
                assert_eq!(spent_alias.error, IoError { tag: 4, code: 1 });
                assert_eq!(
                    hirsel_rt_host::secret::resolve(context, alias)
                        .policy
                        .text(),
                    policy
                );
                hirsel_rt_host::secret::hirsel_core_secret_drop(context, alias);
                let sealer =
                    hirsel_core_schedule_sframe_sealer(context, schedule.value, 1, 5, 0, 11);
                assert_eq!(sealer.error, IoError::OK);
                let mut frame = [0; 23];
                frame[0] = 0x50;
                let mut dst = Buffer {
                    data: frame.as_mut_ptr(),
                    len: 1,
                    capacity: frame.len(),
                };
                let sealed = hirsel_core_packet_seal_into(
                    context,
                    sealer.value,
                    0,
                    &view(b"hirsel"),
                    0,
                    &mut dst,
                    0,
                    &view(b""),
                    12,
                );
                assert_eq!((sealed.error, dst.len), (IoError::OK, 23));
                assert_eq!(frame.as_slice(), unhex(FRAME));
                // The registry's Spent: the import consumed the secret (code 0), unlike a
                // spent mark's Spent, which returns custody before issue (code 1).
                let spent = hirsel_core_schedule_import_sframe(context, 0, again, 13);
                assert_eq!((spent.error.tag, spent.error.code), (4, 0));
                seen.push((sealed.value, spent.value, spent.written));
                hirsel_core_media_drop(context, sealer.value);
                hirsel_core_media_drop(context, schedule.value);
                tape.end(&Ending::returned(&[])).unwrap();
                (*host_file::files(context)).secret_mac_tape = None;
            }
        });
        outcomes.push(seen);
    }
    assert_eq!(outcomes[0], outcomes[1]);
    let file = store.file();
    for secret in [
        BASE.to_vec(),
        unhex(STEP_ONE),
        unhex(KID5_KEY),
        unhex(KID5_SALT),
    ] {
        assert!(!file.windows(secret.len()).any(|w| w == secret));
    }
    assert!(super::test_frames::tape_frames(file).iter().any(|frame| {
        matches!(frame, Frame::Op { op: MEDIA_CAPTURE, out, .. } if out.status == Status::Error { tag: 4, code: 1 })
    }));
    // The seal's delivery is what it appended: the ciphertext and tag after the header.
    assert!(file.windows(22).any(|w| w == &unhex(FRAME)[1..]));
}

fn import_alias(
    store: &mut Store,
    mode: Mode,
    secret: Secret,
    race: Option<&std::sync::Barrier>,
) -> IoError {
    let mut result = None;
    let mut capture = header(REVISION);
    capture.kind = TapeKind::Run(Grants::default());
    in_task(mode == Mode::Record, &mut |context| {
        // SAFETY: the fixture owns its tape and this unit's only designation
        // of the shared import alias until the import resolves custody.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
            (*host_file::files(context)).secret_mac_tape = Some(tape.secret_mac());
            let key = hirsel_rt_host::secret::designate(context, secret.clone());
            assert_eq!(key.error, IoError::OK);
            if let Some(race) = race {
                race.wait();
            }
            let answer = hirsel_core_schedule_import_sframe(context, 0, key.value, 10);
            if answer.error == IoError::OK {
                let sealer = hirsel_core_schedule_sframe_sealer(context, answer.value, 1, 5, 0, 11);
                assert_eq!(sealer.error, IoError::OK);
                hirsel_core_media_drop(context, sealer.value);
                hirsel_core_media_drop(context, answer.value);
            } else {
                assert_eq!(answer.error, IoError { tag: 4, code: 1 });
                let kept = hirsel_rt_host::secret::resolve(context, key.value);
                assert_eq!(kept.policy.text(), secret.policy.text());
                hirsel_rt_host::secret::hirsel_core_secret_drop(context, key.value);
            }
            result = Some(answer.error);
            tape.end(&ending()).unwrap();
            (*host_file::files(context)).secret_mac_tape = None;
        }
    });
    result.unwrap()
}

#[test]
fn a_spent_alias_retains_custody_when_its_winner_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("base");
    std::fs::write(&path, BASE).unwrap();
    let grant = SecretGrant::new(
        "key",
        &format!("file:{}", path.display()),
        "sframe_import(send,4,2)",
    )
    .unwrap();
    let secret = Granted::read(grant, 1).unwrap().secret;
    let race = std::sync::Barrier::new(2);
    let recordings = std::thread::scope(|scope| {
        let runners = [secret.clone(), secret.clone()].map(|alias| {
            let race = &race;
            scope.spawn(move || {
                let mut store = Store::default();
                let verdict = import_alias(&mut store, Mode::Record, alias, Some(race));
                (store, verdict)
            })
        });
        runners.map(|runner| runner.join().unwrap())
    });
    let [first, second] = recordings.each_ref().map(|(_, verdict)| *verdict);
    assert!(matches!(
        (first, second),
        (IoError::OK, IoError { tag: 4, code: 1 }) | (IoError { tag: 4, code: 1 }, IoError::OK)
    ));
    for (mut store, verdict) in recordings {
        let replay = Secret::new(secret.origin, secret.policy.clone(), None, None);
        assert_eq!(
            import_alias(&mut store, Mode::Replay, replay, None),
            verdict
        );
    }
}
