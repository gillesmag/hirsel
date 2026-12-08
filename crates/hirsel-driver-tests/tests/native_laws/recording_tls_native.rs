/// RL3 checks the server's HTTP bytes, RFC 7301's selected index and the
/// OpenSSL digest of the fixture leaf. Replay runs after removing both live
/// inputs, with a counting provider in place of the CLI's refuse-all provider.
#[test]
fn rl3_replays_tls_offline() {
    cli_tls_replay(false);
}

/// RL4 and RL5. The permitted peer receives the exact
/// synthetic grant bytes. Plain TCP and the wrong verified name receive zero.
#[test]
fn rl4_rl5_replays_tls_without_secret_sources() {
    cli_tls_replay(true);
}

#[test]
fn selected_client_identity_and_profiles_execute_checked_source_on_both_backends() {
    let source = include_str!("../../../../core/core/tests/tls_profiled.hirsel").to_owned()
        + "\npub fn main(tasks: Tasks) -> Result[(), Exit] waits { assert(profiled_served(tasks)); assert(selected_client_identity_served(tasks)); Ok(()) }\n";
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
        request.inputs.packages[1] =
            PackageManifest::directory(&core, package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let mut options = native_options(backend, dir.path());
        options.root_limit = 1 << 20;
        options.grant_mask = 1 << grant_kind("Tasks").unwrap();
        let built = product.build(&entry, &options).unwrap();
        hirsel_driver_fixtures::run_clean(&built.executable, 0);
    }
}

fn cli_tls_replay(with_secret: bool) {
    use hirsel_native_fixtures::process;
    use rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpListener},
        os::unix::fs::PermissionsExt,
        sync::Arc,
    };

    const CA: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/ca.pem");
    const LEAF: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/alpha.pem");
    const KEY: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/alpha.key.pem");
    const BETA: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/beta.pem");
    const BETA_KEY: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/beta.key.pem");
    const PEER: &str = include_str!("../../../hirsel-core-rt/testdata/tls/alpha.sha256");
    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: alpha.test\r\n\r\n";
    const RESPONSE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut raw = [0; 32];
    let mut file_bytes = [0; 32];
    if with_secret {
        let mut random = std::fs::File::open("/dev/urandom").unwrap();
        random.read_exact(&mut raw).unwrap();
        random.read_exact(&mut file_bytes).unwrap();
    }
    const OTHER: &str = "synthetic other='s #2";
    let token = format!(r##" synthetic="#{} "##, BASE64.encode(&raw));
    let expected_request = if with_secret {
        [
            b"before:",
            token.as_bytes(),
            b":after\n",
            &file_bytes,
            b":after\nsealed:after\n",
            b"59/3b:|Zg==|Zm8=|Zm9vYmE=|Zm9vYmFy|+/8=\"\\\"\\\\\\b\\t\\n\\f\\r\\u001f\xc3\xa9\xff/\"\n",
        ]
        .concat()
    } else {
        REQUEST.to_vec()
    };
    let response = if with_secret { "Zm9vYmFy" } else { RESPONSE };
    let peer = std::thread::spawn(move || {
        let accept_tls = |leaf, key, alpn| {
            let provider = if with_secret {
                rustls::crypto::ring::default_provider()
            } else {
                let mut provider = rustls::crypto::aws_lc_rs::default_provider();
                provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
                provider
            };
            let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from_pem_slice(leaf).unwrap()],
                    PrivateKeyDer::from_pem_slice(key).unwrap(),
                )
                .unwrap();
            if alpn {
                config.alpn_protocols = vec![b"http/1.1".to_vec()];
            }
            let socket = crate::loopback::accept_local(&listener).unwrap();
            StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), socket)
        };
        if with_secret {
            let mut plain = crate::loopback::accept_local(&listener).unwrap();
            plain.write_all(b"!").unwrap();
            let mut refused = Vec::new();
            plain.read_to_end(&mut refused).unwrap();
            assert!(refused.is_empty(), "plaintext reached plain TCP");
            let mut beta = accept_tls(BETA, BETA_KEY, false);
            beta.read_to_end(&mut refused).unwrap();
            assert!(refused.is_empty(), "plaintext reached beta.test");
        }
        let mut stream = accept_tls(LEAF, KEY, !with_secret);
        let mut request = vec![0; expected_request.len()];
        stream.read_exact(&mut request).unwrap();
        assert!(request == expected_request, "unexpected TLS plaintext");
        // Echo the public RFC 4648 "foobar" vector as the acknowledgement.
        let reply = if with_secret {
            request.rsplit(|&b| b == b'|').nth(1).unwrap()
        } else {
            response.as_bytes()
        };
        stream.write_all(reply).unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
    });

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let fixture = if with_secret {
        include_str!("../../../../core/front/fixtures/recording/tls-secret.hirsel")
    } else {
        include_str!("../../../../core/front/fixtures/recording/tls.hirsel")
    };
    std::fs::write(
        app.join("main.hirsel"),
        fixture.replace("12345", &port.to_string()),
    )
    .unwrap();
    let roots = dir.path().join("roots.pem");
    std::fs::write(&roots, CA).unwrap();
    let tape = dir.path().join("tls.tape");

    let native = native_options(Backend::Cranelift, dir.path());
    let observer_src = dir.path().join("tls-observe.c");
    let observer_obj = dir.path().join("tls-observe.o");
    std::fs::write(&observer_src, include_str!("tape_tls_observe.c")).unwrap();
    command(
        Command::new(native.link.driver())
            .arg("-c")
            .arg(observer_src)
            .arg("-I")
            .arg(root.join("crates/hirsel-core-rt/include"))
            .arg("-o")
            .arg(&observer_obj),
    )
    .unwrap();
    let scripted = root.join(
        std::env::var_os("HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE")
            .expect("scripted recording runtime archive"),
    );
    let (runtime, linker) = with_link_wrappers(
        dir.path(),
        "clang-observe-tls",
        &scripted,
        &observer_obj,
        &["hirsel_core_os_replay", "hirsel_core_host_io"],
    );
    let common = [
        app.display().to_string(),
        "--backend".into(),
        "cranelift".into(),
        "--runtime".into(),
        runtime.display().to_string(),
        "--cc".into(),
        linker.display().to_string(),
        "--libraries".into(),
        root.join("core").display().to_string(),
        "--source-core".into(),
        "--source-std".into(),
        "--store".into(),
        dir.path().join("cache").display().to_string(),
    ];
    let tape_path = tape.to_str().unwrap();
    let invoke = |command: &str, args: &[&str]| {
        let mut call = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        call.extend(common.iter().cloned());
        call.extend(args.iter().map(|&arg| arg.to_owned()));
        process::tape_request_command(&call, dir.path())
    };
    let net = format!(
        "Net=Connect 127.0.0.1/32 {port}-{port};Tls *.test {port}-{port} System;Tls alpha.test {port}-{port} Roots=sha256:{}",
        hirsel_core_ids::hex::encode(&hirsel_pkg::package_content::archive_digest(CA))
    );
    let mut grants = vec!["--grant", &net, "--grant", "Stdout", "--record", tape_path];
    let file = dir.path().join("local-credential");
    let from_file = format!("Secret:local=file:{} to alpha.test", file.display());
    let dotenv = dir.path().join("local #credentials.env");
    let source = format!("dotenv:{}#TOKEN", dotenv.display());
    let from_field = format!("Secret:token={source} to alpha.test mac");
    let binary = dir.path().join("grant-reader");
    if with_secret {
        use std::os::unix::fs::OpenOptionsExt;
        let mut fields = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&dotenv)
            .unwrap();
        write!(
            fields,
            "# synthetic fixture\r\n\r\nTOKEN='{token}'\r\nOTHER=\"{OTHER}\""
        )
        .unwrap();
        std::fs::write(&file, file_bytes).unwrap();
        grants.extend([
            "--grant",
            &from_field,
            "--output",
            binary.to_str().unwrap(),
            "--grant",
            &from_file,
            "--grant",
            "Secret:verifier=env:HIRSEL_TL10_TOKEN verify",
            "--grant",
            "Secret:root=env:HIRSEL_TL10_KDF kdf",
        ]);
    }
    let record = invoke("run", &grants)
        .env("HIRSEL_TL10_TOKEN", &token)
        .env("HIRSEL_TL10_KDF", "0123456789".repeat(8))
        .env("SSL_CERT_FILE", &roots)
        .env_remove("SSL_CERT_DIR")
        .output()
        .unwrap();
    let after = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .split_once(process::CHILD_MARK)
            .expect("request child started")
            .1
            .to_owned()
    };
    let recorded = after(&record.stdout);
    let record_log = after(&record.stderr);
    assert_eq!(record.status.code(), Some(0), "{record_log}");
    peer.join().unwrap();

    let digest_words = (0..64)
        .step_by(16)
        .map(|start| {
            u64::from_str_radix(&PEER[start..start + 16], 16)
                .unwrap()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let expected = if with_secret {
        format!("[secret][secret]{response}mac verified\n")
    } else {
        format!("{RESPONSE}1 {digest_words}\n")
    };
    assert_eq!(recorded, expected);
    assert_eq!(record_log, expected);
    assert_eq!(
        std::fs::metadata(&tape).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let sealed = std::fs::read(&tape).unwrap();
    assert!(!sealed.windows(CA.len()).any(|bytes| bytes == CA));
    assert!(!sealed.windows(LEAF.len()).any(|bytes| bytes == LEAF));

    let assert_secrets_absent = |outputs: &[&[u8]]| {
        let kdf_root = "0123456789".repeat(8);
        // Python hmac.digest, independently of the runtime implementation.
        let kdf_first = [
            68, 139, 36, 231, 245, 6, 65, 79, 136, 52, 109, 246, 128, 87, 34, 195, 187, 76, 231,
            43, 96, 22, 84, 42, 147, 175, 43, 184, 167, 226, 63, 185,
        ];
        let kdf_second = [
            116, 109, 191, 234, 25, 229, 240, 52, 192, 164, 164, 171, 152, 97, 51, 233, 6, 228, 41,
            232, 130, 136, 33, 55, 176, 11, 144, 2, 46, 217, 8, 205,
        ];
        for bytes in [
            raw.as_slice(),
            token.as_bytes(),
            OTHER.as_bytes(),
            file_bytes.as_slice(),
            kdf_root.as_bytes(),
            kdf_first.as_slice(),
            kdf_second.as_slice(),
        ] {
            for form in [
                bytes,
                hirsel_core_ids::hex::encode(bytes).as_bytes(),
                BASE64.encode(bytes).as_bytes(),
            ] {
                for output in outputs {
                    assert!(
                        !output.windows(form.len()).any(|word| word == form),
                        "a Secret representation escaped"
                    );
                }
            }
        }
        let mut padded = [0; 64];
        padded[..token.len()].copy_from_slice(token.as_bytes());
        for pad in [0x36, 0x5c] {
            let material = padded.map(|b| b ^ pad);
            for output in outputs {
                assert!(
                    !output
                        .windows(material.len())
                        .any(|bytes| bytes == material),
                    "a padded MAC key escaped"
                );
            }
        }
    };
    if with_secret {
        assert_secrets_absent(&[sealed.as_slice(), &record.stdout, &record.stderr]);
        // Reuse the linked entry. Any failure to stop before main is observable
        // in the exit status even after the test peer has closed its listener.
        for invalid in [
            format!("OTHER={OTHER}"),
            format!("OTHER={OTHER}\nTOKEN=\"\""),
            format!("TOKEN='{token}'\nTOKEN={OTHER}"),
            format!("TOKEN='{token}'\nOTHER=\"{OTHER}"),
            format!("TOKEN='{token}'\nBAD-NAME={OTHER}"),
            format!("TOKEN='{token}'\nOTHER=x\r"),
        ] {
            std::fs::write(&dotenv, invalid).unwrap();
            let refused = Command::new(&binary)
                .env_remove("HIRSEL_RECORD")
                .env("HIRSEL_TL10_TOKEN", &token)
                .env("HIRSEL_TL10_KDF", "0123456789".repeat(8))
                .output()
                .unwrap();
            assert_secrets_absent(&[&refused.stdout, &refused.stderr]);
            assert_not_started(
                &refused,
                &format!(
                    "not started: grant `token` [secret] source dotenv file `{}`: \
                     field `TOKEN` is missing\n",
                    dotenv.display()
                ),
            );
        }
        for name in ["", "1TOKEN", "BAD-NAME", "TÖKEN"] {
            let bad = format!("dotenv:{}#{name}", dotenv.display());
            let grant = format!("Secret:token={bad} mac");
            let (status, stdout, stderr) =
                process::tape_request_output(invoke("run", &["--grant", &grant]));
            assert_secrets_absent(&[stdout.as_bytes(), stderr.as_bytes()]);
            assert_eq!(status, Some(2));
            assert!(stdout.is_empty());
            assert_eq!(stderr, format!("hirsel: SecretSource({bad:?})\n"));
        }
        std::fs::remove_file(&dotenv).unwrap();
        std::fs::remove_file(&file).unwrap();
    }
    std::fs::remove_file(&roots).unwrap();
    let outputs = dir.path().join("tls-outputs");
    let replay = invoke(
        "tape replay",
        &["--tape", tape_path, "--outputs", outputs.to_str().unwrap()],
    )
    .env("SSL_CERT_FILE", &roots)
    .env_remove("SSL_CERT_DIR")
    .env_remove("HIRSEL_TL10_TOKEN")
    .env_remove("HIRSEL_TL10_KDF")
    .output()
    .unwrap();
    let replay_log = after(&replay.stderr);
    assert_eq!(replay.status.code(), Some(0), "{replay_log}");
    profile_fixture_replay(&common, dir.path(), &tape);
    assert!(after(&replay.stdout).is_empty());
    assert_eq!(replay_log, format!("{recorded}inner calls: 0\n"));
    assert_eq!(std::fs::read(&tape).unwrap(), sealed);
    let captured = std::fs::read(outputs.join("stdout")).unwrap();
    assert_eq!(captured, recorded.as_bytes());
    for entry in std::fs::read_dir(outputs).unwrap() {
        let entry = entry.unwrap();
        assert!(!entry.file_name().as_encoded_bytes().starts_with(b"socket-"));
        if with_secret {
            assert_secrets_absent(&[&std::fs::read(entry.path()).unwrap()]);
        }
    }
    let destination = dir.path().join("raw-export.txt");
    let mut arguments = vec![
        "tape".into(),
        "inspect".into(),
        tape_path.into(),
        "--out".into(),
        destination.display().to_string(),
    ];
    let (code, _, error) = process::tape_request(&arguments, dir.path());
    assert_eq!(code, Some(2));
    assert!(!destination.exists());
    assert!(error.contains("--include-credentials"), "{error}");
    arguments.push("--include-credentials".into());
    let (code, _, error) = process::tape_request(&arguments, dir.path());
    assert_eq!(code, Some(0), "{error}");
    let export = std::fs::read_to_string(destination).unwrap();
    let connect_op = if with_secret { 22 } else { 220 };
    assert!(export.contains(&format!(" op={connect_op} ")), "{export}");
    if with_secret {
        assert!(export.contains("op=23"));
        assert!(export.contains("grant `token` [secret] for tls_send(alpha.test) mac"));
        assert!(export.contains("grant `local` [secret] for tls_send(alpha.test)"));
        assert_secrets_absent(&[&replay.stdout, &replay.stderr, export.as_bytes()]);
        let kdf_op = format!(" op={} ", hirsel_tape_format::op::SECRET_KDF);
        assert_eq!(
            export.lines().filter(|line| line.contains(&kdf_op)).count(),
            2
        );
        let mac_op = format!(" op={} ", hirsel_tape_format::op::SECRET_MAC);
        let mac: Vec<_> = export
            .lines()
            .filter(|line| line.contains(&mac_op))
            .collect();
        // Seven permitted MACs, then wrap, unwrap and the unwrapped MAC. A Denied
        // use and a sealed key's Ed25519 sign (recomputed on replay) issue no frame.
        assert_eq!(
            mac.len(),
            10,
            "MAC operations issued without the necessary use"
        );
        assert_eq!(
            mac[0].split_once(" OP ").unwrap().1,
            mac[1].split_once(" OP ").unwrap().1,
            "CLI and narrow canonical MAC designations differ"
        );
    }
}
