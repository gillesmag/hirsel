mod mock;

use crate::front_cli;
use crate::sealed_store::Vault;
use hirsel_cli_args::{Action, Invocation};
use hirsel_core_net::host_envelope;
use mock::{
    MockCloudflareState, MockRecord, MockRoute53State, start_mock_cloudflare, start_mock_route53,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

const CLOUDFLARE_SECRET: &str = "cf-law-secret-token-9182";
const ROUTE53_SECRET: &str = "r53-law-secret-key-4719";

fn run_front(args: &[&str], api_base: &str) -> (Result<i32, String>, String, String) {
    let Action::Invoke(Invocation::Front(req)) =
        hirsel_cli_args::parse(args.iter().map(|s| (*s).to_owned())).unwrap()
    else {
        panic!("expected front invocation for {args:?}");
    };
    let (res, captured) = hirsel_guard::output::capture(|| {
        front_cli::run_with_base_url(req, Some(api_base)).map_err(|e| e.to_string())
    });
    let stdout = String::from_utf8(captured.out).unwrap();
    let stderr = String::from_utf8(captured.err).unwrap();
    for secret in [CLOUDFLARE_SECRET, ROUTE53_SECRET] {
        assert!(!stdout.contains(secret), "secret leaked to stdout");
        assert!(!stderr.contains(secret), "secret leaked to stderr");
        if let Ok(Err(ref msg)) = res {
            assert!(!msg.contains(secret), "secret leaked in error: {msg}");
        }
    }
    (res.unwrap(), stdout, stderr)
}

fn init_sealed_state(dir: &Path, secret_name: &str, value: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let vault = Vault::at(dir);
    let recovery = host_envelope::public(&[0x42; 32]).unwrap();
    vault.init(recovery).unwrap();
    let recipient = vault.recipient().unwrap();
    let blob = crate::sealed_store::encrypt(secret_name, 1, &recipient, value).unwrap();
    vault.install(secret_name, &blob, false).unwrap();
}

#[test]
fn front_add_cloudflare_idempotent_a_aaaa_upsert_and_refusals() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    init_sealed_state(&state_dir, "cloudflare_dns", CLOUDFLARE_SECRET.as_bytes());
    let zone_id = "023e105f4ecef8ad9ca31a8372d0c353";
    fs::write(
        state_dir.join("host.hcfg"),
        format!(
            r#"host_v1.Host(
    certs: Some(CertSettings(
        dns: Some([
            DnsEntry(
                name: "example.org",
                provider: Cloudflare(
                    zone_id: "{zone_id}",
                    token: Sealed("cloudflare_dns"),
                ),
            ),
        ]),
    )),
)"#
        ),
    )
    .unwrap();

    let cf_state = Arc::new(Mutex::new(MockCloudflareState {
        expected_token: CLOUDFLARE_SECRET.into(),
        expected_zone: zone_id.into(),
        records: Vec::new(),
        next_id: 0,
        calls: Vec::new(),
        fail_next: None,
    }));
    let server = start_mock_cloudflare(Arc::clone(&cf_state));
    let state_arg = state_dir.to_str().unwrap();

    // 1. Create A + AAAA when missing.
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "203.0.113.10,2001:db8::10",
            "--ttl",
            "120",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let env_doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(env_doc["v"], 2);
    assert_eq!(env_doc["exit"], 0);
    let doc = &env_doc["result"];
    assert_eq!(
        doc["summary"],
        json!({"created": 2, "updated": 0, "unchanged": 0})
    );
    assert_eq!(doc["records"][0]["type"], "A");
    assert_eq!(doc["records"][0]["action"], "created");
    assert_eq!(doc["records"][0]["ttl"], 120);
    assert_eq!(doc["records"][0]["proxied"], false);
    assert_eq!(doc["records"][1]["type"], "AAAA");
    assert_eq!(doc["records"][1]["action"], "created");
    assert_eq!(doc["records"][1]["address"], "2001:db8::10");
    {
        let calls = &cf_state.lock().unwrap().calls;
        let methods: Vec<&str> = calls.iter().map(|c| c.method.as_str()).collect();
        assert_eq!(methods, vec!["GET", "POST", "GET", "POST"]);
    }

    // 2. Re-run with identical IPs (non-canonical IPv6 spelling) -> pure no-op (GET only).
    cf_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "APP.EXAMPLE.ORG.",
            "--address",
            "203.0.113.10,2001:0db8:0000:0000::10",
            "--ttl",
            "120",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(
        doc["summary"],
        json!({"created": 0, "updated": 0, "unchanged": 2})
    );
    {
        let calls = &cf_state.lock().unwrap().calls;
        let methods: Vec<&str> = calls.iter().map(|c| c.method.as_str()).collect();
        assert_eq!(methods, vec!["GET", "GET"]);
    }

    // 3. Change IPv4 only -> PUT on A, no-op on AAAA.
    cf_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "198.51.100.20,2001:db8::10",
            "--ttl",
            "120",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(
        doc["summary"],
        json!({"created": 0, "updated": 1, "unchanged": 1})
    );
    assert_eq!(doc["records"][0]["action"], "updated");
    assert_eq!(doc["records"][0]["address"], "198.51.100.20");
    assert_eq!(doc["records"][1]["action"], "unchanged");
    {
        let calls = &cf_state.lock().unwrap().calls;
        let methods: Vec<&str> = calls.iter().map(|c| c.method.as_str()).collect();
        assert_eq!(methods, vec!["GET", "PUT", "GET"]);
    }

    // 4. Enable --proxied -> updates with proxied: true, ttl: 1, then second run is no-op.
    cf_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "198.51.100.20",
            "--proxied",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(doc["records"][0]["action"], "updated");
    assert_eq!(doc["records"][0]["proxied"], true);
    assert_eq!(doc["records"][0]["ttl"], 1);
    cf_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "198.51.100.20",
            "--proxied",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(doc["records"][0]["action"], "unchanged");
    assert_eq!(cf_state.lock().unwrap().calls.len(), 1);

    // 5. Duplicate stale A record is cleaned up via DELETE during update.
    cf_state.lock().unwrap().records.push(MockRecord {
        id: "rec-stale".into(),
        record_type: "A".into(),
        name: "app.example.org".into(),
        content: "203.0.113.99".into(),
        ttl: 60,
        proxied: false,
    });
    cf_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "198.51.100.20",
            "--proxied",
            "--state",
            state_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(doc["records"][0]["action"], "updated");
    assert_eq!(
        cf_state
            .lock()
            .unwrap()
            .records
            .iter()
            .filter(|r| r.record_type == "A" && r.name == "app.example.org")
            .count(),
        1
    );

    // 6. Manifest batch upsert (including wildcard front) + plain text table output.
    let recipe = "a".repeat(64);
    let manifest = temp.path().join("stack.hcfg");
    fs::write(
        &manifest,
        format!(
            r#"pkg_v1.Stack(
    members: [
        ("web", StackMember(
            role: Root,
            recipe: Some("{recipe}"),
            package: Package(
                name: "local/web",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(
                    places: [],
                    serve: Some([Http(["web.example.org", "*.example.org"])]),
                )),
            ),
        )),
    ],
)"#
        ),
    )
    .unwrap();
    let (res, text_out, _) = run_front(
        &[
            "front",
            "add",
            "--manifest",
            manifest.to_str().unwrap(),
            "--address",
            "203.0.113.55",
            "--state",
            state_arg,
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    assert!(
        text_out.contains("web.example.org") && text_out.contains("created"),
        "{text_out}"
    );
    assert!(
        text_out.contains("*.example.org") && text_out.contains("created"),
        "{text_out}"
    );

    // 7. Explicit errors: invalid IP, duplicate IPv4, missing --address, invalid hostname,
    //    invalid TTL, proxied with non-1 TTL -> all fail BEFORE hitting HTTP.
    cf_state.lock().unwrap().calls.clear();
    for bad in [
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "not-an-ip",
            "--state",
            state_arg,
        ][..],
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "1.2.3.4,5.6.7.8",
            "--state",
            state_arg,
        ],
        &["front", "add", "app.example.org", "--state", state_arg],
        &[
            "front",
            "add",
            "203.0.113.10",
            "--address",
            "203.0.113.10",
            "--state",
            state_arg,
        ],
        &[
            "front",
            "add",
            "bad host",
            "--address",
            "203.0.113.10",
            "--state",
            state_arg,
        ],
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "203.0.113.10",
            "--ttl",
            "0",
            "--state",
            state_arg,
        ],
        &[
            "front",
            "add",
            "app.example.org",
            "--address",
            "203.0.113.10",
            "--proxied",
            "--ttl",
            "300",
            "--state",
            state_arg,
        ],
        &[
            "front",
            "add",
            "--address",
            "203.0.113.10",
            "--state",
            state_arg,
        ],
    ] {
        let (res, _, _) = run_front(bad, &server.base_url);
        assert!(res.is_err(), "expected refusal for {bad:?}");
    }
    assert!(
        cf_state.lock().unwrap().calls.is_empty(),
        "invalid inputs must refuse before making any HTTP call"
    );

    // 8. HTTP 403 / 503 / success:false refusals never silently succeed.
    for (status, body) in [
        (
            403,
            r#"{"success":false,"errors":[{"code":9109,"message":"Forbidden"}]}"#,
        ),
        (
            503,
            r#"{"success":false,"errors":[{"code":5000,"message":"Service unavailable"}]}"#,
        ),
        (
            200,
            r#"{"success":false,"errors":[{"code":81057,"message":"Record conflict"}]}"#,
        ),
    ] {
        cf_state.lock().unwrap().fail_next = Some((status, body.into()));
        let (res, _, _) = run_front(
            &[
                "front",
                "add",
                "fail.example.org",
                "--address",
                "203.0.113.10",
                "--state",
                state_arg,
            ],
            &server.base_url,
        );
        let err = res.expect_err("HTTP refusal must fail");
        assert!(err.contains("Cloudflare"), "unexpected error: {err}");
    }
}

#[test]
fn front_add_route53_upsert_and_provider_selection_refusals() {
    let temp = tempfile::tempdir().unwrap();
    let token_file = temp.path().join("r53.key");
    fs::write(&token_file, format!("{ROUTE53_SECRET}\n")).unwrap();
    let cf_file = temp.path().join("cf.key");
    fs::write(&cf_file, format!("{CLOUDFLARE_SECRET}\n")).unwrap();
    let settings = temp.path().join("host.hcfg");
    fs::write(
        &settings,
        format!(
            r#"host_v1.Host(
    certs: Some(CertSettings(
        dns: Some([
            DnsEntry(
                name: "aws-primary",
                provider: Route53(
                    hosted_zone: "ZTESTZONE123",
                    access_key_id: "AKIATESTKEY",
                    secret_key: File("{}"),
                ),
            ),
            DnsEntry(
                name: "cf-secondary",
                provider: Cloudflare(
                    zone_id: "zone-secondary",
                    token: File("{}"),
                ),
            ),
        ]),
    )),
)"#,
            token_file.display(),
            cf_file.display(),
        ),
    )
    .unwrap();

    let r53_state = Arc::new(Mutex::new(MockRoute53State {
        expected_zone: "ZTESTZONE123".into(),
        expected_access_key: "AKIATESTKEY".into(),
        records: BTreeMap::new(),
        calls: Vec::new(),
        fail_next: None,
    }));
    let server = start_mock_route53(Arc::clone(&r53_state));
    let settings_arg = settings.to_str().unwrap();

    // Ambiguous multi-provider without zone-suffix match or --provider refuses.
    let (res, _, _) = run_front(
        &[
            "front",
            "add",
            "app.example.net",
            "--address",
            "203.0.113.30",
            "--settings",
            settings_arg,
        ],
        &server.base_url,
    );
    assert!(res.unwrap_err().contains("--provider"));

    // Route 53 refuses --proxied before making any network call.
    let (res, _, _) = run_front(
        &[
            "front",
            "add",
            "app.example.net",
            "--address",
            "203.0.113.30",
            "--proxied",
            "--provider",
            "aws-primary",
            "--settings",
            settings_arg,
        ],
        &server.base_url,
    );
    assert!(res.unwrap_err().contains("--proxied"));
    assert!(r53_state.lock().unwrap().calls.is_empty());

    // 1. Create A + AAAA via Route 53 SigV4.
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "*.example.net",
            "--address",
            "203.0.113.30,2001:db8::30",
            "--ttl",
            "90",
            "--provider",
            "aws-primary",
            "--settings",
            settings_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(
        doc["summary"],
        json!({"created": 2, "updated": 0, "unchanged": 0})
    );
    assert_eq!(doc["records"][0]["proxied"], Value::Null);

    // 2. Re-run -> unchanged (GET only, no POST).
    r53_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "*.example.net",
            "--address",
            "203.0.113.30,2001:db8::30",
            "--ttl",
            "90",
            "--provider",
            "aws-primary",
            "--settings",
            settings_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(
        doc["summary"],
        json!({"created": 0, "updated": 0, "unchanged": 2})
    );
    assert!(
        r53_state
            .lock()
            .unwrap()
            .calls
            .iter()
            .all(|c| c.method == "GET")
    );

    // 3. Update IPv6 -> A unchanged, AAAA updated.
    r53_state.lock().unwrap().calls.clear();
    let (res, out, _) = run_front(
        &[
            "front",
            "add",
            "*.example.net",
            "--address",
            "203.0.113.30,2001:db8::31",
            "--ttl",
            "90",
            "--provider",
            "aws-primary",
            "--settings",
            settings_arg,
            "--json",
        ],
        &server.base_url,
    );
    assert_eq!(res.unwrap(), 0);
    let doc: Value = serde_json::from_str::<Value>(&out).unwrap()["result"].clone();
    assert_eq!(
        doc["summary"],
        json!({"created": 0, "updated": 1, "unchanged": 1})
    );

    // 4. Route 53 HTTP 500 refusal fails explicitly.
    r53_state.lock().unwrap().fail_next = Some(500);
    let (res, _, _) = run_front(
        &[
            "front",
            "add",
            "fail.example.net",
            "--address",
            "203.0.113.30",
            "--provider",
            "aws-primary",
            "--settings",
            settings_arg,
        ],
        &server.base_url,
    );
    assert!(res.unwrap_err().contains("HTTP 500"));

    // 5. Missing host.certs.dns fails explicitly.
    let empty_settings = temp.path().join("empty-host.hcfg");
    fs::write(&empty_settings, "host_v1.Host()").unwrap();
    let (res, _, _) = run_front(
        &[
            "front",
            "add",
            "app.example.net",
            "--address",
            "203.0.113.30",
            "--settings",
            empty_settings.to_str().unwrap(),
        ],
        &server.base_url,
    );
    assert!(res.unwrap_err().contains("host.certs.dns"));
}

#[test]
fn front_cli_binary_exposes_help_and_refuses_bad_input() {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let empty_host = temp.path().join("host.hcfg");
    fs::write(&empty_host, "host_v1.Host()").unwrap();

    let help = Command::new(&binary)
        .args(["front", "add", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(help_text.contains("--address"), "{help_text}");
    assert!(help_text.contains("--ttl"), "{help_text}");
    assert!(help_text.contains("--proxied"), "{help_text}");

    let bad_ip = Command::new(&binary)
        .args([
            "front",
            "add",
            "app.example.org",
            "--address",
            "999.999.999.999",
            "--settings",
            empty_host.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_ip.status.success());
    assert!(
        String::from_utf8_lossy(&bad_ip.stderr).contains("invalid IP address"),
        "{}",
        String::from_utf8_lossy(&bad_ip.stderr)
    );

    let missing_dns = Command::new(&binary)
        .args([
            "front",
            "add",
            "app.example.org",
            "--address",
            "203.0.113.10",
            "--settings",
            empty_host.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!missing_dns.status.success());
    assert!(
        String::from_utf8_lossy(&missing_dns.stderr).contains("host.certs.dns"),
        "{}",
        String::from_utf8_lossy(&missing_dns.stderr)
    );
}
