use super::*;
use hirsel_config_schema::Config;
use hirsel_config_schema::host_v1::{Binding, DnsEntry, DnsProviderSpec, Host};
use std::io::ErrorKind;

#[test]
fn registry_readiness_host_settings_require_opt_in_and_keep_the_limits() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let arguments = || {
        vec![
            "--hirsel-compiler-settings=/etc/hirsel/registry/settings.hcfg".into(),
            format!("{REGISTRY_HOST_SETTINGS}{}", file.path().display()),
            "--set".into(),
            "host.registry.http_slots=8".into(),
        ]
    };
    for (fields, recording) in [
        ("threshold_ms: Some(12)", None),
        ("enabled: Some(false), memory_bytes: Some(8192)", None),
        (
            "enabled: Some(true)",
            Some("--registry-readiness-flight=1000,65536,60000"),
        ),
        (
            "enabled: Some(true), threshold_ms: Some(250), memory_bytes: Some(8192), interval_ms: Some(90000)",
            Some("--registry-readiness-flight=250,8192,90000"),
        ),
    ] {
        std::fs::write(
            file.path(),
            format!("host_v1.Host(registry_readiness: Some(RegistryReadiness({fields})))"),
        )
        .unwrap();
        let expected = ["--hirsel-compiler-settings=/etc/hirsel/registry/settings.hcfg"]
            .into_iter()
            .chain(recording)
            .chain(["--set", "host.registry.http_slots=8"])
            .collect::<Vec<_>>();
        assert_eq!(registry_readiness_arguments(arguments()).unwrap(), expected);
    }
    for (setting, value) in [
        ("enabled", "1"),
        ("memory_bytes", "8191"),
        ("threshold_ms", "0"),
        ("threshold_ms", "18446744073709551615"),
        ("interval_ms", "59999"),
    ] {
        std::fs::write(
            file.path(),
            format!("host_v1.Host(registry_readiness: Some(RegistryReadiness({setting}: Some({value}))))"),
        )
        .unwrap();
        assert!(
            registry_readiness_arguments(arguments())
                .unwrap_err()
                .to_string()
                .contains(setting)
        );
    }
}

fn test_edge_vault(work: &std::path::Path) -> (crate::sealed_store::Vault, [u8; 32]) {
    let vault = crate::sealed_store::Vault::at(work);
    vault
        .init(hirsel_core_net::host_envelope::public(&[37; 32]).unwrap())
        .unwrap();
    let recipient = vault.recipient().unwrap();
    let ciphertext = crate::sealed_store::encrypt("edge.1", 1, &recipient, &[42; 32]).unwrap();
    vault.install("edge.1", &ciphertext, false).unwrap();
    (vault, recipient)
}

fn certs_with_dns(entries: Vec<DnsEntry>) -> CertSettings {
    CertSettings {
        directory: Some("https://acme-staging-v02.api.letsencrypt.org/directory".into()),
        contact: Some("mailto:ops@example.org".into()),
        terms_agreed: Some(true),
        dns: Some(entries),
    }
}

fn dns_error(err: &std::io::Error) -> &DnsCredentialError {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<DnsCredentialError>())
        .unwrap_or_else(|| panic!("expected typed DnsCredentialError, got: {err}"))
}

fn run_isolated_config(law: &str, marker: &str, body: impl FnOnce(&std::path::Path)) {
    if let Some(work) = std::env::var_os(marker) {
        body(std::path::Path::new(&work));
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let mut child = hirsel_test_platform::process::command();
    child
        .env(marker, work.path())
        .env("XDG_CONFIG_HOME", work.path().join("config"));
    hirsel_test_platform::process::run_exactly(child, law);
}

#[test]
fn edge_start_allows_http01_only_hosts_without_dns_entries() {
    run_isolated_config(
        "launch_settings::tests::edge_start_allows_http01_only_hosts_without_dns_entries",
        "HIRSEL_TEST_EDGE_START_HTTP01",
        |work| {
            let (_vault, _recipient) = test_edge_vault(work);
            let edge = Edge { kek: vec![1] };

            for certs in [
                None,
                Some(CertSettings {
                    directory: None,
                    contact: None,
                    terms_agreed: None,
                    dns: None,
                }),
                Some(certs_with_dns(Vec::new())),
            ] {
                let (rights, words) = edge_start(&edge, certs.as_ref(), work).unwrap();
                assert_eq!(rights.len(), 1, "expected only the single KEK right");
                assert!(
                    words.iter().any(|w| w == "--certs-dns-grants=00000000"),
                    "expected empty DNS grant list in {words:?}"
                );
            }
        },
    );
}

#[test]
fn edge_start_refuses_missing_unreadable_or_malformed_dns_credentials() {
    run_isolated_config(
        "launch_settings::tests::edge_start_refuses_missing_unreadable_or_malformed_dns_credentials",
        "HIRSEL_TEST_EDGE_START_DNS01",
        |work| {
            let (vault, recipient) = test_edge_vault(work);
            let edge = Edge { kek: vec![1] };

            // 1. Missing file credential for Cloudflare refuses with typed diagnostic.
            let missing_file = work.join("missing-cf-token");
            let certs = certs_with_dns(vec![DnsEntry {
                name: "cloudflare".into(),
                provider: DnsProviderSpec::Cloudflare {
                    zone_id: "zone-1".into(),
                    token: Binding::File(missing_file.display().to_string()),
                },
            }]);
            let err = edge_start(&edge, Some(&certs), work)
                .err()
                .expect("missing Cloudflare token file must refuse edge_start");
            assert_eq!(err.kind(), ErrorKind::NotFound);
            let typed = dns_error(&err);
            assert_eq!(typed.scope, "host.certs.dns");
            assert_eq!(typed.entry, "cloudflare");
            assert_eq!(typed.provider, "cloudflare");
            assert!(matches!(
                typed.failure,
                DnsCredentialFailure::UnreadableFile { .. }
            ));

            // 2. Unreadable file path (directory) for Route 53 refuses with typed diagnostic.
            let dir_path = work.join("not-a-file");
            std::fs::create_dir(&dir_path).unwrap();
            let certs = certs_with_dns(vec![DnsEntry {
                name: "aws-primary".into(),
                provider: DnsProviderSpec::Route53 {
                    hosted_zone: "Z123".into(),
                    access_key_id: "AKIATEST".into(),
                    secret_key: Binding::File(dir_path.display().to_string()),
                },
            }]);
            let err = edge_start(&edge, Some(&certs), work)
                .err()
                .expect("unreadable Route 53 secret path must refuse edge_start");
            let typed = dns_error(&err);
            assert_eq!(typed.entry, "aws-primary");
            assert_eq!(typed.provider, "route53");
            assert!(matches!(
                typed.failure,
                DnsCredentialFailure::UnreadableFile { .. }
            ));

            // 3. Missing environment variable refuses with MissingEnv.
            let env_name = "HIRSEL_TEST_MISSING_DNS01_CREDENTIAL_9225";
            assert!(std::env::var_os(env_name).is_none());
            let certs = certs_with_dns(vec![DnsEntry {
                name: "cf-env".into(),
                provider: DnsProviderSpec::Cloudflare {
                    zone_id: "zone-1".into(),
                    token: Binding::Environment(env_name.into()),
                },
            }]);
            let err = edge_start(&edge, Some(&certs), work)
                .err()
                .expect("missing env DNS credential must refuse edge_start");
            assert_eq!(err.kind(), ErrorKind::NotFound);
            let typed = dns_error(&err);
            assert_eq!(typed.entry, "cf-env");
            assert_eq!(
                typed.failure,
                DnsCredentialFailure::MissingEnv(env_name.into())
            );

            // 4. Missing sealed secret and invalid sealed secret name both refuse.
            let certs = certs_with_dns(vec![DnsEntry {
                name: "cf-sealed-missing".into(),
                provider: DnsProviderSpec::Cloudflare {
                    zone_id: "zone-1".into(),
                    token: Binding::Sealed("cf_missing".into()),
                },
            }]);
            let err = edge_start(&edge, Some(&certs), work)
                .err()
                .expect("missing sealed DNS credential must refuse edge_start");
            let typed = dns_error(&err);
            assert_eq!(typed.entry, "cf-sealed-missing");
            assert!(matches!(
                &typed.failure,
                DnsCredentialFailure::UnreadableSealed { name, .. } if name == "cf_missing"
            ));

            let certs = certs_with_dns(vec![DnsEntry {
                name: "cf-sealed-invalid".into(),
                provider: DnsProviderSpec::Cloudflare {
                    zone_id: "zone-1".into(),
                    token: Binding::Sealed("../escape".into()),
                },
            }]);
            let err = edge_start(&edge, Some(&certs), work)
                .err()
                .expect("invalid sealed secret name must refuse edge_start");
            assert_eq!(err.kind(), ErrorKind::InvalidInput);
            let typed = dns_error(&err);
            assert_eq!(
                typed.failure,
                DnsCredentialFailure::InvalidSealedName("../escape".into())
            );

            // 5. Empty and malformed credentials refuse with InvalidData and never leak bytes.
            let cases: &[(&str, &[u8], &str, bool)] = &[
                ("empty", b"", "empty", true),
                ("newlines-only", b"\r\n\n", "newlines-only", true),
                ("embedded-newline", b"secretA\nsecretB", "secretA", false),
                ("control-byte", b"secretNul\x00tail", "secretNul", false),
                ("whitespace", b"secret space", "secret", false),
                ("non-ascii", b"secret\xffbyte", "secret", false),
            ];
            for (label, raw, forbidden_leak, expect_empty) in cases {
                let path = work.join(format!("bad-{label}"));
                std::fs::write(&path, raw).unwrap();
                let certs = certs_with_dns(vec![DnsEntry {
                    name: format!("cf-{label}"),
                    provider: DnsProviderSpec::Cloudflare {
                        zone_id: "zone-1".into(),
                        token: Binding::File(path.display().to_string()),
                    },
                }]);
                let err = edge_start(&edge, Some(&certs), work)
                    .err()
                    .unwrap_or_else(|| panic!("malformed credential {label} must refuse"));
                assert_eq!(err.kind(), ErrorKind::InvalidData);
                let typed = dns_error(&err);
                assert_eq!(typed.entry, format!("cf-{label}"));
                if *expect_empty {
                    assert_eq!(typed.failure, DnsCredentialFailure::Empty);
                } else {
                    assert!(matches!(typed.failure, DnsCredentialFailure::Malformed(_)));
                    let msg = err.to_string();
                    assert!(
                        !msg.contains(forbidden_leak),
                        "diagnostic for {label} leaked secret bytes: {msg}"
                    );
                }
            }

            // 6. One valid entry + one missing entry must refuse the whole start.
            let good_cf = work.join("good-cf");
            std::fs::write(&good_cf, b"valid-cf-token-123\r\n").unwrap();
            let mixed = certs_with_dns(vec![
                DnsEntry {
                    name: "good".into(),
                    provider: DnsProviderSpec::Cloudflare {
                        zone_id: "zone-good".into(),
                        token: Binding::File(good_cf.display().to_string()),
                    },
                },
                DnsEntry {
                    name: "broken".into(),
                    provider: DnsProviderSpec::Cloudflare {
                        zone_id: "zone-bad".into(),
                        token: Binding::File(missing_file.display().to_string()),
                    },
                },
            ]);
            let err = edge_start(&edge, Some(&mixed), work)
                .err()
                .expect("mixed valid+missing DNS entries must refuse edge_start");
            assert_eq!(dns_error(&err).entry, "broken");

            // 7. Valid file + valid sealed credentials succeed with stripped bytes & policies.
            let sealed_r53 =
                crate::sealed_store::encrypt("r53_key", 1, &recipient, b"valid-r53-secret\n")
                    .unwrap();
            vault.install("r53_key", &sealed_r53, false).unwrap();
            let valid = certs_with_dns(vec![
                DnsEntry {
                    name: "cf".into(),
                    provider: DnsProviderSpec::Cloudflare {
                        zone_id: "zone-good".into(),
                        token: Binding::File(good_cf.display().to_string()),
                    },
                },
                DnsEntry {
                    name: "aws".into(),
                    provider: DnsProviderSpec::Route53 {
                        hosted_zone: "ZGOOD".into(),
                        access_key_id: "AKIAGOOD".into(),
                        secret_key: Binding::Sealed("r53_key".into()),
                    },
                },
            ]);
            let (rights, words) = edge_start(&edge, Some(&valid), work).unwrap();
            assert_eq!(rights.len(), 3, "expected 1 KEK + 2 DNS rights");
            assert_eq!(rights[1].policy, "tls_send(api.cloudflare.com)");
            assert_eq!(rights[1].material.as_slice(), b"valid-cf-token-123");
            // The Route 53 key pair is one credential right; no word names the key id.
            assert_eq!(
                rights[2].label,
                hirsel_core_net::secret_rights::label(
                    hirsel_core_net::secret_rights::EDGE_DNS_CRED,
                    1
                )
            );
            assert_eq!(rights[2].policy, "kdf");
            assert_eq!(
                rights[2].material.as_slice(),
                format!(
                    r#"{{"AccessKeyId":"AKIAGOOD","SecretAccessKey":"{}","Token":"","Expiration":"never"}}"#,
                    "valid-r53-secret"
                )
                .as_bytes()
            );
            assert!(
                words.iter().any(|w| {
                    w.starts_with("--certs-dns-grants=") && w != "--certs-dns-grants=00000000"
                }),
                "expected encoded DNS grants in {words:?}"
            );
            let key_hex = hirsel_core_ids::hex::encode(b"AKIAGOOD");
            assert!(
                words
                    .iter()
                    .all(|w| !w.contains("AKIAGOOD") && !w.to_lowercase().contains(&key_hex)),
                "an argument names the Route 53 key id: {words:?}"
            );

            // 8. A quote or backslash in either Route 53 half refuses: the document holds
            // no escape.
            for (label, key_id, secret) in [
                ("secret-quote", "AKIAGOOD", &b"bad\"secret"[..]),
                ("secret-backslash", "AKIAGOOD", b"bad\\secret"),
                ("id-quote", "AKIA\"BAD", b"valid-r53-secret"),
                ("id-backslash", "AKIA\\BAD", b"valid-r53-secret"),
                ("id-space", "AKIA BAD", b"valid-r53-secret"),
                ("id-empty", "", b"valid-r53-secret"),
            ] {
                let path = work.join(format!("r53-{label}"));
                std::fs::write(&path, secret).unwrap();
                let certs = certs_with_dns(vec![DnsEntry {
                    name: format!("aws-{label}"),
                    provider: DnsProviderSpec::Route53 {
                        hosted_zone: "ZGOOD".into(),
                        access_key_id: key_id.into(),
                        secret_key: Binding::File(path.display().to_string()),
                    },
                }]);
                let err = edge_start(&edge, Some(&certs), work)
                    .err()
                    .unwrap_or_else(|| panic!("Route 53 {label} must refuse"));
                assert_eq!(err.kind(), ErrorKind::InvalidData, "{label}");
                let typed = dns_error(&err);
                assert_eq!(typed.entry, format!("aws-{label}"));
                assert!(matches!(typed.failure, DnsCredentialFailure::Malformed(_)));
                assert!(
                    !err.to_string().to_lowercase().contains("bad"),
                    "{label} leaked: {err}"
                );
            }
        },
    );
}

#[test]
fn host_policy_binds_retired_code_budget() {
    fn resolve(value: Option<&str>) -> Result<u64, String> {
        let mut settings = Assignments::default();
        if let Some(value) = value {
            settings.insert(&format!("{}={value}", MODULE_RETIRED.key))?;
        }
        let policy = HostPolicy::resolve(&mut settings, None)?;
        settings.finish()?;
        Ok(policy.retired_code_bytes)
    }

    assert_eq!(resolve(None).unwrap(), 64 << 20);
    assert_eq!(resolve(Some("0")).unwrap(), 0);
    assert!(
        resolve(Some("-1"))
            .unwrap_err()
            .contains(MODULE_RETIRED.key)
    );
}

#[test]
fn host_policy_refuses_malformed_dns_credential_bindings() {
    for doc in [
        r#"host_v1.Host(certs: Some(CertSettings(dns: Some([
            DnsEntry(name: "cf", provider: Cloudflare(zone_id: "z1", token: Environment("")))
        ]))))"#,
        r#"host_v1.Host(certs: Some(CertSettings(dns: Some([
            DnsEntry(name: "cf", provider: Cloudflare(zone_id: "z1", token: File("")))
        ]))))"#,
        r#"host_v1.Host(certs: Some(CertSettings(dns: Some([
            DnsEntry(name: "cf", provider: Cloudflare(zone_id: "z1", token: Sealed("../bad")))
        ]))))"#,
    ] {
        let host = Host::read(doc.as_bytes(), Default::default()).unwrap();
        let err = HostPolicy::resolve(&mut Assignments::default(), Some(&host)).unwrap_err();
        assert!(
            err.contains("host.certs.dns"),
            "expected host.certs.dns refusal, got: {err}"
        );
    }
}
