use hirsel_test_platform::imds::{ImdsRound, fake_imds, imds_script};

/// TLS-7 CR3: the IMDS exchange. Each line the program prints is the outcome
/// of one fetch against a scripted IMDSv2 server, in order: an expiry of
/// `2026-11-23T12:00:00Z` read as 1795435200000000000 (`date -ud`), a 404 on
/// the role's credentials, three malformed documents (no `SecretAccessKey`,
/// an escaped value, `Code` `Expired`), `Room(20, 7)` for a 7-byte token
/// with 3 bytes of room, both strings left empty, and `Net(TimedOut)` from a
/// server that never answers under a 50 ms deadline. The grant holds
/// `redact(64)`: the 40-byte key redacts to `***`, and a 65-byte key is
/// `Invalid` at fetch. A `static` source is refused at its spelling.
#[test]
fn cr3_imds_exchange() {
    let source = r#"
fn say(out: Stdout, text: String) -> Result[(), Exit] waits {
    result.unwrap(stdout.write(out, text))
    Ok(())
}

fn malformed(c: Cred, out: Stdout) -> Result[(), Exit] waits {
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    match cred.fetch(c, mut key_id, mut token, Never) {
        Error(Malformed) => say(out, "malformed\n"),
        _ => Error(Exit(status: 9)),
    }
}

pub fn main(c: Cred, clock: Clock, out: Stdout) -> Result[(), Exit] waits {
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    let (key, expires) = result.unwrap(cred.fetch(c, mut key_id, mut token, Never))
    if expires != 1795435200000000000u64 {
        return Error(Exit(status: 4))
    }
    say(out, "expiry\n")?
    let mut r = result.unwrap(secret.redactor(key))
    let mut scrubbed: Bytes = list.with_capacity(64)
    let _ = result.unwrap(secret.redact(mut r, b"id=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY;\n",
        mut scrubbed))
    let _ = result.unwrap(secret.redact_finish(mut r, mut scrubbed))
    if scrubbed != b"id=***;\n" {
        return Error(Exit(status: 11))
    }
    say(out, "redacted\n")?
    let mut key_id_404 = string.with_capacity(64)
    let mut token_404 = string.with_capacity(64)
    match cred.fetch(c, mut key_id_404, mut token_404, Never) {
        Error(Status(code)) => if code == 404u16 {
            say(out, "404\n")?
        } else {
            return Error(Exit(status: 5))
        },
        _ => return Error(Exit(status: 6)),
    }
    malformed(c, out)?
    malformed(c, out)?
    malformed(c, out)?
    let mut key_id_room = string.with_capacity(64)
    let mut token_room = string.with_capacity(3)
    match cred.fetch(c, mut key_id_room, mut token_room, Never) {
        Error(Room(key_id: k, token: t)) => if k == 20u64 && t == 7u64 {
            say(out, "room[")?
            say(out, key_id_room)?
            say(out, "|")?
            say(out, token_room)?
            say(out, "]\n")?
        } else {
            return Error(Exit(status: 7))
        },
        _ => return Error(Exit(status: 8)),
    }
    let mut key_id_late = string.with_capacity(64)
    let mut token_late = string.with_capacity(64)
    match cred.fetch(c, mut key_id_late, mut token_late, At(clock, host.mono_ns(clock) + 50000000u64)) {
        Error(Net(TimedOut)) => say(out, "timeout\n")?,
        _ => return Error(Exit(status: 10)),
    }
    let mut key_id_long = string.with_capacity(64)
    let mut token_long = string.with_capacity(64)
    match cred.fetch(c, mut key_id_long, mut token_long, Never) {
        Error(Invalid) => say(out, "invalid\n"),
        _ => Error(Exit(status: 12)),
    }
}
"#;
    let document = |fields: &str| -> Vec<u8> {
        format!(
            r#"{{"Code":"Success","Type":"AWS-HMAC",{fields}"Expiration":"2026-11-23T12:00:00Z"}}"#
        )
        .into_bytes()
    };
    let good = document(
        r#""AccessKeyId":"ASIAIOSFODNN7EXAMPLE","SecretAccessKey":"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY","Token":"TOKEN07","#,
    );
    let (port, server) = imds_script(
        vec![
            ImdsRound::Credentials(good.clone()),
            ImdsRound::Status(404),
            ImdsRound::Credentials(document(
                r#""AccessKeyId":"ASIAIOSFODNN7EXAMPLE","Token":"TOKEN07","#,
            )),
            ImdsRound::Credentials(document(
                r#""AccessKeyId":"ASIA\u0049OSFODNN7EXAMPLE","SecretAccessKey":"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY","Token":"TOKEN07","#,
            )),
            ImdsRound::Credentials(
                String::from_utf8(good.clone())
                    .unwrap()
                    .replace(r#""Code":"Success""#, r#""Code":"Expired""#)
                    .into_bytes(),
            ),
            ImdsRound::Credentials(good),
            ImdsRound::Silent,
            ImdsRound::Credentials(document(&format!(
                r#""AccessKeyId":"ASIAIOSFODNN7EXAMPLE","SecretAccessKey":"{}","Token":"TOKEN07","#,
                "k".repeat(65)
            ))),
        ],
        42,
    );
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] = PackageManifest::directory(&root, package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = (1 << grant_kind("Stdout").unwrap()) | (1 << grant_kind("Clock").unwrap());
    options.cred_grants = vec![
        hirsel_core_net::CredGrant::new("c", &format!("imds:127.0.0.1:{port}"), "mac redact(64)")
            .unwrap(),
    ];
    let build = product.build(&entry, &options).unwrap();
    let settings = dir.path().join("network.hcfg");
    let write_settings = |ttl| {
        std::fs::write(
            &settings,
            format!("host_v1.Network(credentials: Some(ImdsSettings(imds_ttl_s: Some({ttl}))))"),
        )
        .unwrap();
    };
    let run = || {
        Command::new(&build.executable)
            .env("HIRSEL_NETWORK_SETTINGS", &settings)
            .output()
            .unwrap()
    };
    for invalid in [0, 21601] {
        write_settings(invalid);
        let refused = run();
        assert_eq!(refused.status.code(), Some(103));
        assert_eq!(
            String::from_utf8_lossy(&refused.stderr),
            format!(
                "not started: host grants could not be configured: host.credentials.imds_ttl_s: {invalid} is outside 1..=21600\n"
            )
        );
    }
    write_settings(42);
    let output = run();
    assert!(
        output.status.success(),
        "{} {:?} {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "expiry\nredacted\n404\nmalformed\nmalformed\nmalformed\nroom[|]\ntimeout\ninvalid\n"
    );
    assert_eq!(
        hirsel_core_net::CredGrant::parse("Cred:aws=static mac"),
        Err(hirsel_core_net::CredGrant::SYNTAX)
    );
}
