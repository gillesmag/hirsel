//! The signer laws: each signer source's proof checked by Hirsel's own verifier, and the
//! least-privileged choice among discovered signers.

use super::{Fixture, Peer, item, jws, key_subject, pem, put};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

// The OpenSSH 9.6p1 `ed` key of hirsel-lang/ssh laws.hirsel: its private seed, its public key,
// `ssh-keygen -l -E sha256`'s fingerprint, and the binary SSHSIG that
// `ssh-keygen -Y sign -f ed -n file -O hashalg=sha512` made over MSG.
const ED_SEED: &str = "182e1f66579280b89da5ee31e24365921f882cade437fcca3151f4c002364b91";
const ED_PUBLIC: &str = "ae6842f8287a96eb0ab0710b38f7dd3e3c96c36b7571bc2b59055dd965153c6f";
const ED_FINGERPRINT: &str = "SHA256:HamYg5jM4Ua+P3UdIu2xF2k0VXEFrKvWBkW9oM+KlDU";
const ED_MSG_SIG: &str = "U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgrmhC+Ch6lusKsHELOPfdPjyWw2t1cbwrWQVd2WUVPG8AAAAEZmlsZQAAAAAAAAAGc2hhNTEyAAAAUwAAAAtzc2gtZWQyNTUxOQAAAEA1pgdpxzzPArojbCMEKxtd7AcMyzBQR+JaeJmFyJkJs7zc5R1zN2q0CdCbGYIOndjYDZthTyl+rWfJdiiG024P";
const MSG: &[u8] = b"hello hirsel\n";
// NIST ACVP ML-DSA-65 keyGen; tgId 2 tcId 26 gives the key-store key its seed and public key.
const ACVP_KEY_GEN: (&str, &str) = (
    include_str!(
        "../../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-keyGen-FIPS204/prompt.json"
    ),
    include_str!(
        "../../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-keyGen-FIPS204/expectedResults.json"
    ),
);
// RFC 9881's seed-only ML-DSA-65 PKCS#8 header (tls.md's signing keys): the seed follows.
const MLDSA65_SEED_PKCS8: [u8; 22] = [
    0x30, 0x34, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x12, 0x04, 0x22, 0x80, 0x20,
];

#[test]
fn keygen_creates_a_private_seed_file_and_reports_its_public_identity() {
    use super::super::signer::keys::{Key, parse};
    use hirsel_core_net::mldsa65;

    let driver = hirsel_native_fixtures::workspace()
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = "keys/owner.pem";
    let key_file = dir.path().join(path);
    let run = |options: &[&str]| {
        std::process::Command::new(&driver)
            .current_dir(dir.path())
            .args(["registry", "keygen", path])
            .args(options)
            .output()
            .unwrap()
    };
    let created = run(&["--json"]);
    assert_eq!(created.status.code(), Some(0), "registry keygen failed");
    assert_eq!(
        fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let contents = fs::read_to_string(&key_file).unwrap();
    let lines: Vec<_> = contents.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0] == "-----BEGIN PRIVATE KEY-----" && lines[3] == "-----END PRIVATE KEY-----");
    assert_eq!(lines[1].len(), 64);
    let body = lines[1..3].concat();
    let der = BASE64.decode(&body).unwrap();
    assert_eq!(der.len(), 54);
    let seed = mldsa65::seed(&der).expect("RFC 9881 seed form");
    let key = parse(contents.as_bytes(), path).unwrap();
    assert!(matches!(key, Key::MlDsa65 { .. }));
    let report: Value = serde_json::from_slice(&created.stdout).unwrap();
    let public = BASE64
        .decode(report["public_key"].as_str().unwrap())
        .unwrap();
    let fingerprint = BASE64.encode(Sha256::digest(&public));
    assert!(
        report
            == json!({
                "path": path, "algorithm": "ml-dsa-65", "public_key": BASE64.encode(&public),
                "subject": key.subject(),
                "fingerprint": format!("MLDSA65 SHA256:{}", fingerprint.trim_end_matches('=')),
            })
    );
    assert!(mldsa65::verify_mldsa65(
        &public,
        MSG,
        &key.sign("file", MSG).unwrap()
    ));

    let refused = run(&[]);
    assert!(refused.status.code().is_some_and(|code| code != 0));
    assert!(String::from_utf8_lossy(&refused.stderr).contains(path));
    assert!(fs::read(&key_file).unwrap() == contents.as_bytes());
    for bytes in [
        &created.stdout,
        &created.stderr,
        &refused.stdout,
        &refused.stderr,
    ] {
        let stream = String::from_utf8_lossy(bytes);
        assert!(!stream.contains("PRIVATE KEY"));
        let compact: String = stream.split_ascii_whitespace().collect();
        assert!(!compact.contains(&BASE64.encode(seed)));
        assert!(!compact.contains(&body));
    }
    // Exercise the human form under a umask that removes the owner's write permission.
    let other_path = "keys/second.pem";
    let human = std::process::Command::new("sh")
        .current_dir(dir.path())
        .args(["-c", r#"umask 0277; exec "$@""#, "keygen-law"])
        .arg(driver)
        .args(["registry", "keygen", other_path])
        .output()
        .unwrap();
    assert!(human.status.success() && human.stderr.is_empty());
    let other_file = dir.path().join(other_path);
    assert_eq!(
        fs::metadata(&other_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let other = parse(&fs::read(other_file).unwrap(), other_path)
        .unwrap()
        .subject();
    assert_ne!(other, key.subject());
    let other_public = BASE64.decode(other[1].as_str().unwrap()).unwrap();
    let print = BASE64.encode(Sha256::digest(other_public));
    let expected = format!(
        "path: {other_path}\nalgorithm: ml-dsa-65\nfingerprint: MLDSA65 SHA256:{}\nsubject: {other}\n",
        print.trim_end_matches('=')
    );
    assert!(human.stdout == expected.as_bytes());
}

// Catches a signer source whose proof the registry's verifier refuses: an ML-DSA-65 key derived
// from the seed other than FIPS 204 does (its grant names ACVP's public key), a signature over
// other bytes than the intent, SSHSIG framed, hashed or namespaced other than PROTOCOL.sshsig
// (the OpenSSH key and the agent must reproduce ssh-keygen's signature byte for byte), an sk
// signature without its flags and counter, a fingerprint other than ssh-keygen's, and a source
// read from the wrong place. Each proof is then checked by Hirsel's own verifiers
// (`mldsa65.verify`, `ed25519.verify`, `ssh.sig`) in a compile-time assertion.
#[test]
fn every_signer_source_signs_an_intent_its_verifier_accepts() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    let dir = fixture.dir.path();
    let random = ring::rand::SystemRandom::new();

    let (mldsa_seed, mldsa_public) = acvp_key();
    let mldsa = json!(["ml-dsa-65", BASE64.encode(&mldsa_public)]);
    let ed_public = unhex(ED_PUBLIC);
    let ed_pair = Ed25519KeyPair::from_seed_and_public_key(&unhex(ED_SEED), &ed_public).unwrap();
    let ed = key_subject(&ed_public);
    let text_pkcs8 = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
    let text = key_subject(
        Ed25519KeyPair::from_pkcs8(text_pkcs8.as_ref())
            .unwrap()
            .public_key()
            .as_ref(),
    );
    let sk_pkcs8 = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
    let sk_pair = Ed25519KeyPair::from_pkcs8(sk_pkcs8.as_ref()).unwrap();
    let sk = json!([
        "sk-ed25519",
        BASE64.encode(sk_pair.public_key().as_ref()),
        "ssh:"
    ]);
    fixture.configure_grants(
        &peer,
        vec![
            publisher(&mldsa, Some(&["base"]), false),
            publisher(&text, Some(&["base"]), false),
            publisher(&ed, None, false),
            publisher(&sk, Some(&["base"]), false),
        ],
    );

    let openssh = dir.join("ed");
    fs::write(&openssh, openssh_file(&unhex(ED_SEED), &ed_public)).unwrap();
    let ed_signature = BASE64.decode(ED_MSG_SIG).unwrap();
    let file_key = super::super::signer::keys::parse(&fs::read(&openssh).unwrap(), "ed").unwrap();
    assert_eq!(file_key.sign("file", MSG).unwrap(), ed_signature);
    assert_eq!(
        super::super::signer::ssh::fingerprint(&ed),
        format!("ED25519 {ED_FINGERPRINT}")
    );

    let agent = Agent::start(
        &dir.join("agent"),
        vec![
            Held::other(),
            Held::new(ed_pair, None),
            Held::new(sk_pair, Some("ssh:")),
        ],
    );
    let agent_keys = super::super::signer::agent::identities(&agent.socket).unwrap();
    assert_eq!(
        agent_keys
            .iter()
            .map(|key| &key.subject)
            .collect::<Vec<_>>(),
        [&ed, &sk]
    );
    assert_eq!(agent_keys[0].sign("file", MSG).unwrap(), ed_signature);

    let store = dir.join("data/hirsel/keys");
    fs::create_dir_all(&store).unwrap();
    let scoped = store.join("fixture.test");
    fs::write(
        &scoped,
        pem(
            "PRIVATE KEY",
            &[&MLDSA65_SEED_PKCS8[..], &mldsa_seed].concat(),
        ),
    )
    .unwrap();
    fs::set_permissions(&scoped, fs::Permissions::from_mode(0o600)).unwrap();
    let home = dir.join("home/.ssh");
    fs::create_dir_all(&home).unwrap();

    let socket = agent.socket.to_str().unwrap().to_owned();
    let owner = fixture.subject();
    let runs: Vec<(&str, Vec<&str>, Vec<(&str, String)>, &Value)> = vec![
        ("key store", vec![], vec![], &mldsa),
        (
            "HIRSEL_SIGNING_KEY text",
            vec![],
            vec![(
                "HIRSEL_SIGNING_KEY",
                pem("PRIVATE KEY", text_pkcs8.as_ref()),
            )],
            &text,
        ),
        (
            "HIRSEL_OWNER_KEY path",
            vec![],
            vec![(
                "HIRSEL_OWNER_KEY",
                dir.join("signing.pem").to_str().unwrap().to_owned(),
            )],
            &owner,
        ),
        (
            "--key OpenSSH",
            vec!["--key", openssh.to_str().unwrap()],
            vec![],
            &ed,
        ),
        (
            "--agent-key",
            vec!["--agent-key", ED_FINGERPRINT],
            vec![("SSH_AUTH_SOCK", socket.clone())],
            &ed,
        ),
        (
            "ssh-agent",
            vec![],
            vec![("SSH_AUTH_SOCK", socket.clone())],
            &sk,
        ),
        ("~/.ssh/id_ed25519", vec![], vec![], &ed),
    ];
    for (source, signer, env, subject) in runs {
        if source == "HIRSEL_SIGNING_KEY text" {
            fs::remove_file(&scoped).unwrap();
        }
        if source == "~/.ssh/id_ed25519" {
            fs::copy(&openssh, home.join("id_ed25519")).unwrap();
        }
        let before = peer.state.lock().unwrap().signed.len();
        let result = fixture.publish_as("workspace/base", &signer, &env);
        assert_eq!(result.0, Some(0), "{source}: {result:?}");
        let state = peer.state.lock().unwrap();
        assert_eq!(state.signed.len(), before + 1, "{source}");
        assert_eq!(&state.signed[before].0, subject, "{source}: {result:?}");
    }
    let signed = peer.state.lock().unwrap().signed.clone();
    // An Ed25519 signature is deterministic, so every SSH-held source of the one key made the
    // same SSHSIG.
    assert_eq!(signed[3].2, signed[4].2);
    assert_eq!(signed[3].2, signed[6].2);
    let verify = fixture.verify_package(&signed);
    assert_eq!(verify.0, Some(0), "{verify:?}");
    let mut tampered = signed.clone();
    tampered[5].1.push(b' ');
    let refused = fixture.verify_package(&tampered);
    // A constant whose initialiser fails is refused (LANG-20): the package is no vacuous pass.
    assert!(
        refused.0 != Some(0) && refused.2.contains("LANG-20"),
        "{refused:?}"
    );
}

// Catches a client that signs with the first signer it finds instead of the least-privileged
// one whose grant permits the action, ranks the roles in another order, breaks a tie other
// than by discovery order, or lets a grant sign outside its packages or actions. The order is
// cli.md's: a publisher listing packages, then a publisher for every package, then a publisher
// with `advise`, then an owner.
#[test]
fn least_privileged_grant_follows_the_cli_order() {
    use super::super::signer::least_privileged;
    use hirsel_pkg::registry_verify::{Action, Grant, Role};
    let grant = |n: u8, role: Role| Grant {
        subject: json!(["ed25519", BASE64.encode([n; 32])]),
        role,
    };
    let listed = grant(
        1,
        Role::Publisher {
            packages: Some(vec!["base".into()]),
            advise: false,
        },
    );
    let other = grant(
        2,
        Role::Publisher {
            packages: Some(vec!["left".into()]),
            advise: false,
        },
    );
    let every = grant(
        3,
        Role::Publisher {
            packages: None,
            advise: false,
        },
    );
    let every_too = grant(
        4,
        Role::Publisher {
            packages: None,
            advise: false,
        },
    );
    let advise = grant(
        5,
        Role::Publisher {
            packages: None,
            advise: true,
        },
    );
    let owner = grant(6, Role::Owner);
    let publish = Action::Publish("base");
    let cases: [(&[&Grant], Action<'_>, Option<usize>); 13] = [
        (&[&owner, &advise, &every, &listed], publish, Some(3)),
        (&[&owner, &advise, &every], publish, Some(2)),
        (&[&owner, &advise], publish, Some(1)),
        (&[&owner], publish, Some(0)),
        (&[&other, &owner], publish, Some(1)),
        (&[&other], publish, None),
        (&[&every_too, &every], publish, Some(0)),
        (&[&every, &every_too], publish, Some(0)),
        (&[&owner, &every, &advise], Action::Advise("base"), Some(2)),
        (&[&every, &listed], Action::Advise("base"), None),
        (&[&listed, &advise, &owner], Action::Rebind, Some(2)),
        (&[&listed, &every, &advise], Action::Retire, None),
        (&[&advise, &owner], Action::Reinstate, Some(1)),
    ];
    for (candidates, action, expected) in cases {
        let held: Vec<Vec<&Grant>> = candidates.iter().map(|grant| vec![*grant]).collect();
        let chosen = least_privileged(&held, action).map(|(index, chosen)| {
            assert_eq!(chosen, candidates[index]);
            index
        });
        assert_eq!(chosen, expected, "{candidates:?} {action:?}");
    }
}

// Catches the CLI signing a publish with an owner key found first while a publisher key holds
// a grant, an explicit `--key` that falls back to the discovered signers when its own key holds
// no grant, and a key-store file other users can read accepted as a signer.
#[test]
fn a_publish_signs_with_the_least_privileged_discovered_key() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    let dir = fixture.dir.path();
    let random = ring::rand::SystemRandom::new();
    let publisher_pkcs8 = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
    let publisher_subject = key_subject(
        Ed25519KeyPair::from_pkcs8(publisher_pkcs8.as_ref())
            .unwrap()
            .public_key()
            .as_ref(),
    );
    fixture.configure_grants(
        &peer,
        vec![publisher(&publisher_subject, Some(&["base"]), false)],
    );
    let store = dir.join("data/hirsel/keys");
    fs::create_dir_all(&store).unwrap();
    let scoped = store.join("fixture.test");
    fs::write(&scoped, pem("PRIVATE KEY", publisher_pkcs8.as_ref())).unwrap();
    let owner_env = [(
        "HIRSEL_OWNER_KEY",
        dir.join("signing.pem").to_str().unwrap().to_owned(),
    )];

    fs::set_permissions(&scoped, fs::Permissions::from_mode(0o644)).unwrap();
    let readable = fixture.publish_as("workspace/base", &[], &owner_env);
    assert!(
        readable.0 != Some(0) && readable.2.contains("mode 0600"),
        "{readable:?}"
    );
    fs::set_permissions(&scoped, fs::Permissions::from_mode(0o600)).unwrap();

    for (text, diagnostic) in [
        (
            format!(
                "-----BEGIN PRIVATE KEY-----\n{}!!!=\n-----END PRIVATE KEY-----",
                "A".repeat(64)
            ),
            "HIRSEL_SIGNING_KEY is not a PEM PKCS#8 or OpenSSH private key",
        ),
        (
            pem("PRIVATE KEY", b"invalid DER"),
            "HIRSEL_SIGNING_KEY is neither an Ed25519 (RFC 8410) nor an ML-DSA-65 seed-only (RFC 9881) PKCS#8 key",
        ),
        (
            pem("OPENSSH PRIVATE KEY", b"openssh-key-v1\0"),
            "HIRSEL_SIGNING_KEY is a malformed OpenSSH private key",
        ),
    ] {
        let refused = fixture.publish_as("workspace/base", &[], &[("HIRSEL_SIGNING_KEY", text)]);
        assert_eq!(refused.0, Some(2), "{refused:?}");
        assert!(refused.2.contains(diagnostic), "{refused:?}");
    }

    let unknown = dir.join("unknown.pem");
    let unknown_pkcs8 = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
    let mut at_limit = pem("PRIVATE KEY", unknown_pkcs8.as_ref()).into_bytes();
    at_limit.resize(64 * 1024, b' ');
    fs::write(&unknown, &at_limit).unwrap();
    let explicit = fixture.publish_as(
        "workspace/base",
        &["--key", unknown.to_str().unwrap()],
        &owner_env,
    );
    assert!(
        explicit.0 != Some(0) && explicit.2.contains("no signer holds a grant"),
        "{explicit:?}"
    );

    at_limit.push(b' ');
    fs::write(&unknown, &at_limit).unwrap();
    let oversized =
        fixture.publish_as("workspace/base", &["--key", unknown.to_str().unwrap()], &[]);
    assert_eq!(oversized.0, Some(2), "{oversized:?}");
    assert!(oversized.2.contains("exceeds 65536 bytes"), "{oversized:?}");
    assert!(peer.state.lock().unwrap().signed.is_empty());

    let published = fixture.publish_as("workspace/base", &[], &owner_env);
    assert_eq!(published.0, Some(0), "{published:?}");
    assert!(
        published.2.contains("publisher of fixture.test"),
        "{published:?}"
    );
    let state = peer.state.lock().unwrap();
    assert_eq!(state.signed.len(), 1);
    assert_eq!(state.signed[0].0, publisher_subject);
}

// Catches a GitHub token requested with another audience than registry.md's PerIntent one
// (origin, action, root and the SHA-256 of the exact intent bytes the client submits), a
// request without the job's bearer token, and a workflow subject derived other than the
// spec's example: `workflow_ref` less its repository prefix and ref suffix.
#[test]
fn a_github_job_signs_with_a_per_intent_token() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    let workflow = json!([
        "oidc",
        "https://token.actions.githubusercontent.com",
        "123",
        ".github/workflows/publish.yml",
        "release"
    ]);
    fixture.configure_grants(&peer, vec![publisher(&workflow, None, false)]);
    let env = [
        (
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            format!("https://{}/token?api-version=2.0", peer.authority),
        ),
        ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "job-bearer".to_owned()),
    ];
    let published = fixture.publish_as("workspace/base", &[], &env);
    assert_eq!(published.0, Some(0), "{published:?}");
    let state = peer.state.lock().unwrap();
    assert_eq!(state.tokens.len(), 1, "{published:?}");
    let (audience, bearer, token) = &state.tokens[0];
    assert_eq!(bearer, "bearer job-bearer");
    let (subject, intent, proof) = &state.signed[0];
    assert_eq!(subject, &workflow);
    assert_eq!(proof, token);
    let root = serde_json::from_slice::<Value>(intent).unwrap()[5].clone();
    assert_eq!(
        audience,
        &format!(
            "https://{}/intent/publish/{}/{}",
            peer.authority,
            root.as_str().unwrap(),
            hirsel_core_ids::hex::encode(&Sha256::digest(intent))
        )
    );
}

// Catches a GitLab fixed-audience token offered for a second intent (registry.md §1: it
// authorizes at most one), a subject derived other than by the gitlab profile, an
// environment-free grant that fails to match a job in an environment, and a merge-request
// pipeline's token, whose project_id names the source project, accepted as a signer.
#[test]
fn a_gitlab_token_signs_one_intent() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    let pipeline = json!([
        "oidc",
        "https://gitlab.example",
        "77",
        ".gitlab-ci.yml",
        null
    ]);
    fixture.configure_grants(&peer, vec![publisher(&pipeline, None, false)]);
    let claims = |source: &str| {
        json!({
            "iss": "https://gitlab.example",
            "aud": format!("https://{}", peer.authority),
            "project_id": "77",
            "project_path": "acme/build",
            "ci_config_ref_uri": "gitlab.example/acme/build//.gitlab-ci.yml@refs/heads/main",
            "environment": "production",
            "pipeline_source": source,
        })
    };
    let token = jws(&claims("push"));
    let published = fixture.publish_as(
        "workspace",
        &["--workspace"],
        &[("HIRSEL_ID_TOKEN", token.clone())],
    );
    assert!(
        published.0 != Some(0)
            && published
                .2
                .contains("no signer holds a grant permitting publish"),
        "{published:?}"
    );
    {
        let state = peer.state.lock().unwrap();
        assert_eq!(state.posts, ["base"]);
        assert_eq!(state.signed.len(), 1);
        assert_eq!(state.signed[0].0, pipeline);
        assert_eq!(state.signed[0].2, token);
    }

    let connections = peer.state.lock().unwrap().connections;
    let merge = fixture.publish_as(
        "workspace/base",
        &[],
        &[("HIRSEL_ID_TOKEN", jws(&claims("merge_request_event")))],
    );
    assert!(
        merge.0 != Some(0) && merge.2.contains("merge-request pipeline"),
        "{merge:?}"
    );
    assert_eq!(peer.state.lock().unwrap().connections, connections);
}

/// Hirsel's verifiers for each key proof kind, each failing a compile-time assertion with
/// "proof does not verify": raw Ed25519 and ML-DSA-65 over the intent bytes, and SSHSIG under
/// `hirsel-intent` by exactly the subject's SSH public key blob.
const VERIFIERS: &str = r#"fn bytes_of(text: String) -> Bytes {
    let mut out: Bytes = list.new()
    if !std.hex.decode(mut out, string.as_bytes(text)) {
        core.fail("bad hex")
    }
    out
}

fn b64(text: String) -> Bytes {
    let mut out: Bytes = list.new()
    if !std.base64.decode(mut out, string.as_bytes(text)) {
        core.fail("bad base64")
    }
    out
}

fn raw_ed25519(key: String, msg: String, proof: String) {
    if !ed25519.verify(b64(key), bytes_of(msg), b64(proof)) {
        core.fail("proof does not verify")
    }
}

fn raw_mldsa65(key: String, msg: String, proof: String) {
    if !mldsa65.verify(b64(key), bytes_of(msg), b64(proof)) {
        core.fail("proof does not verify")
    }
}

fn sshsig_by(blob: String, msg: String, proof: String) {
    let Ok(sig) = ssh.sig.parse(b64(proof)) else {
        core.fail("proof does not verify")
    }
    let Ok(verified) = ssh.sig.verify(sig, "hirsel-intent", bytes_of(msg)) else {
        core.fail("proof does not verify")
    }
    let mut key: Bytes = list.new()
    let Ok(_) = ssh.encode(clone(verified.key), mut key) else {
        core.fail("proof does not verify")
    }
    if key != b64(blob) {
        core.fail("proof does not verify")
    }
}
"#;

fn publisher(subject: &Value, packages: Option<&[&str]>, advise: bool) -> Value {
    let actions = if advise {
        json!(["advise", "publish"])
    } else {
        json!(["publish"])
    };
    json!(["publisher", subject, packages, actions])
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

/// ACVP keyGen tgId 2 tcId 26: the seed and the public key FIPS 204 derives from it.
fn acvp_key() -> ([u8; 32], Vec<u8>) {
    let case = |text: &str, field: &str| {
        let doc: Value = serde_json::from_str(text).unwrap();
        let group = doc["testGroups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["tgId"] == 2)
            .unwrap()
            .clone();
        let test = group["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|test| test["tcId"] == 26)
            .unwrap()
            .clone();
        unhex(test[field].as_str().unwrap())
    };
    (
        case(ACVP_KEY_GEN.0, "seed").try_into().unwrap(),
        case(ACVP_KEY_GEN.1, "pk"),
    )
}

/// PROTOCOL.key: an unencrypted `openssh-key-v1` file holding one Ed25519 key.
fn openssh_file(seed: &[u8], public: &[u8]) -> String {
    let mut blob = Vec::new();
    put(&mut blob, b"ssh-ed25519");
    put(&mut blob, public);
    let mut private = [0x5e, 0xed, 0x5e, 0xed, 0x5e, 0xed, 0x5e, 0xed].to_vec();
    put(&mut private, b"ssh-ed25519");
    put(&mut private, public);
    put(&mut private, &[seed, public].concat());
    put(&mut private, b"law");
    let mut pad = 1;
    while private.len() % 8 != 0 {
        private.push(pad);
        pad += 1;
    }
    let mut file = b"openssh-key-v1\0".to_vec();
    put(&mut file, b"none");
    put(&mut file, b"none");
    put(&mut file, b"");
    file.extend(1u32.to_be_bytes());
    put(&mut file, &blob);
    put(&mut file, &private);
    pem("OPENSSH PRIVATE KEY", &file)
}

/// One key an ssh-agent law holds: an Ed25519 or FIDO Ed25519 key, or a key of another type.
struct Held {
    blob: Vec<u8>,
    pair: Option<Ed25519KeyPair>,
    application: Option<&'static str>,
}

/// The sk-dummy provider's counter (hirsel-lang/ssh laws.hirsel).
const SK_COUNTER: u32 = 0x1234_5678;

impl Held {
    fn new(pair: Ed25519KeyPair, application: Option<&'static str>) -> Self {
        let mut blob = Vec::new();
        match application {
            None => {
                put(&mut blob, b"ssh-ed25519");
                put(&mut blob, pair.public_key().as_ref());
            }
            Some(application) => {
                put(&mut blob, b"sk-ssh-ed25519@openssh.com");
                put(&mut blob, pair.public_key().as_ref());
                put(&mut blob, application.as_bytes());
            }
        }
        Self {
            blob,
            pair: Some(pair),
            application,
        }
    }

    /// An ECDSA key blob, which no intent signer uses.
    fn other() -> Self {
        let mut blob = Vec::new();
        put(&mut blob, b"ecdsa-sha2-nistp256");
        put(&mut blob, b"nistp256");
        put(&mut blob, &[4; 65]);
        Self {
            blob,
            pair: None,
            application: None,
        }
    }

    /// draft-miller-ssh-agent's signature blob over `data`: RFC 8709's, or for a security key
    /// PROTOCOL.u2f's over SHA-256(application), flags, counter and SHA-256(data).
    fn sign(&self, data: &[u8]) -> Vec<u8> {
        let pair = self.pair.as_ref().expect("an Ed25519-family key");
        let mut blob = Vec::new();
        match self.application {
            None => {
                put(&mut blob, b"ssh-ed25519");
                put(&mut blob, pair.sign(data).as_ref());
            }
            Some(application) => {
                let mut signed = Sha256::digest(application.as_bytes()).to_vec();
                signed.push(1);
                signed.extend(SK_COUNTER.to_be_bytes());
                signed.extend(Sha256::digest(data));
                put(&mut blob, b"sk-ssh-ed25519@openssh.com");
                put(&mut blob, pair.sign(&signed).as_ref());
                blob.push(1);
                blob.extend(SK_COUNTER.to_be_bytes());
            }
        }
        blob
    }
}

/// An ssh-agent on a Unix socket that answers REQUEST_IDENTITIES and SIGN_REQUEST, one
/// message per connection, as the client sends them.
struct Agent {
    socket: std::path::PathBuf,
    stop: Option<mpsc::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Agent {
    fn start(socket: &Path, keys: Vec<Held>) -> Self {
        assert!(socket.as_os_str().len() < 100, "{}", socket.display());
        let listener = UnixListener::bind(socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut length = [0; 4];
                        stream.read_exact(&mut length).unwrap();
                        let mut message = vec![0; u32::from_be_bytes(length) as usize];
                        stream.read_exact(&mut message).unwrap();
                        let mut reply = Vec::new();
                        match message[0] {
                            11 => {
                                reply.push(12);
                                reply.extend((keys.len() as u32).to_be_bytes());
                                for key in &keys {
                                    put(&mut reply, &key.blob);
                                    put(&mut reply, b"law");
                                }
                            }
                            13 => {
                                let mut body = &message[1..];
                                let blob = item(&mut body);
                                let data = item(&mut body);
                                assert_eq!(body, [0; 4]);
                                match keys.iter().find(|key| key.blob == blob) {
                                    Some(key) => {
                                        reply.push(14);
                                        put(&mut reply, &key.sign(data));
                                    }
                                    None => reply.push(5),
                                }
                            }
                            kind => panic!("unexpected agent message {kind}"),
                        }
                        stream
                            .write_all(&(reply.len() as u32).to_be_bytes())
                            .unwrap();
                        stream.write_all(&reply).unwrap();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stopped.recv_timeout(Duration::from_millis(5))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                        {
                            break;
                        }
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            socket: socket.to_owned(),
            stop: Some(stop),
            worker: Some(worker),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop.take();
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

impl Fixture {
    /// Checks a package whose compile-time assertions verify each `(subject, intent, proof)`
    /// with Hirsel's verifier for its kind.
    fn verify_package(&self, signed: &[(Value, Vec<u8>, String)]) -> (Option<i32>, String, String) {
        let dir = self.dir.path().join("verify");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("hirsel.hcfg"),
            "pkg_v1.Package(name: \"local/verify\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"lib.hirsel\", \"lib\")], dependencies: [(\"ssh\", Published(package: \"hirsel.ai/ssh\", major: 1, root: \"sha256:a88a6d53e9963a5257e45a71d2ab74396b82203d0bb2a1730869e7abd4851f64\", locator: Store, authority: [])), (\"std\", Toolchain(package: \"std\", major: 1, authority: []))])\n",
        )
        .unwrap();
        let mut source = VERIFIERS.to_owned();
        for (subject, intent, proof) in signed {
            let msg = hirsel_core_ids::hex::encode(intent);
            let key = subject[1].as_str().unwrap();
            let public = BASE64.decode(key).unwrap();
            let mut blob = Vec::new();
            let call = match subject[0].as_str().unwrap() {
                "ml-dsa-65" => format!("raw_mldsa65(\"{key}\", \"{msg}\", \"{proof}\")"),
                "ed25519" if BASE64.decode(proof).unwrap().len() == 64 => {
                    format!("raw_ed25519(\"{key}\", \"{msg}\", \"{proof}\")")
                }
                "ed25519" => {
                    put(&mut blob, b"ssh-ed25519");
                    put(&mut blob, &public);
                    format!(
                        "sshsig_by(\"{}\", \"{msg}\", \"{proof}\")",
                        BASE64.encode(&blob)
                    )
                }
                "sk-ed25519" => {
                    put(&mut blob, b"sk-ssh-ed25519@openssh.com");
                    put(&mut blob, &public);
                    put(&mut blob, subject[2].as_str().unwrap().as_bytes());
                    format!(
                        "sshsig_by(\"{}\", \"{msg}\", \"{proof}\")",
                        BASE64.encode(&blob)
                    )
                }
                kind => panic!("no key verifier for {kind}"),
            };
            source.push_str(&format!("\nconst _: () = {call}\n"));
        }
        fs::write(dir.join("lib.hirsel"), source).unwrap();
        self.run(
            "verify",
            &[
                "check",
                ".",
                "--libraries",
                self.libraries.to_str().unwrap(),
            ],
        )
    }
}
