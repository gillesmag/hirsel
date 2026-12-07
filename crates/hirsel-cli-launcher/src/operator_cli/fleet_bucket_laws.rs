use super::{Coordinates, Credential, check_enrollment, check_owner_binding, parse_bounded_count};

#[test]
fn place_count_enforces_host_max_and_batch_bounds() {
    for (key, default, min, max, valid) in [
        ("fleet.place.host_max", 64, 1, 1_048_576, 1_048_576),
        ("fleet.place.host_retained_max", 64, 1, 1_048_576, 1_048_576),
        ("fleet.place.batch", 64, 1, 1024, 2),
        ("fleet.control.head_clients", 64, 1, 4096, 128),
        ("fleet.control.background", 1, 1, 64, 8),
        ("fleet.control.cold_heads_per_s", 10, 0, 1000, 0),
        ("fleet.score.window_s", 3600, 60, 86_400, 300),
    ] {
        assert_eq!(
            parse_bounded_count(key, None, default, min, max).unwrap(),
            default
        );
        assert_eq!(
            parse_bounded_count(key, Some(""), default, min, max).unwrap(),
            default
        );
        assert_eq!(
            parse_bounded_count(key, Some(&min.to_string()), default, min, max).unwrap(),
            min
        );
        assert_eq!(
            parse_bounded_count(key, Some(&valid.to_string()), default, min, max).unwrap(),
            valid
        );
        assert_eq!(
            parse_bounded_count(key, Some(&max.to_string()), default, min, max).unwrap(),
            max
        );
        let over = (max + 1).to_string();
        let mut bads: Vec<&str> = vec![over.as_str(), "-1", "abc", "64x"];
        if min > 0 {
            bads.push("0");
        }
        for bad in bads {
            let err = parse_bounded_count(key, Some(bad), default, min, max).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("{key} accepts {min} through {max}")
            );
        }
    }
}

// Enrollment refuses an owner selection the endpoint cannot carry, on the endpoint
// `fleet bucket` stores and sends to s3.
#[test]
fn enrollment_requires_the_owner_exactly_on_aws() {
    let owner = Some("012345678901");
    for (endpoint, region, selected, admitted) in [
        ("https://s3.nl-ams.scw.cloud", "nl-ams", None, true),
        ("https://s3.nl-ams.scw.cloud", "nl-ams", owner, false),
        (
            "https://s3.us-east-1.amazonaws.com",
            "us-east-1",
            None,
            false,
        ),
        (
            "https://s3.us-east-1.amazonaws.com",
            "us-east-1",
            owner,
            true,
        ),
        (
            "https://S3.EU-WEST-1.AMAZONAWS.COM.:443/",
            "eu-west-1",
            owner,
            true,
        ),
        (
            "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
            "cn-north-1",
            owner,
            true,
        ),
        (
            "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
            "cn-north-1",
            None,
            false,
        ),
        (
            "https://s3-fips.cn-north-1.amazonaws.com.cn",
            "cn-north-1",
            owner,
            false,
        ),
        ("https://s3.notamazonaws.com", "us-east-1", None, true),
        (
            "https://s3.us-east-1.amazonaws.com:",
            "us-east-1",
            owner,
            true,
        ),
        // Loopback HTTP is not an AWS endpoint for enrollment, unlike s3's refusal.
        ("http://127.0.0.1:7700", "us-east-1", None, true),
        ("http://127.0.0.1:7700", "us-east-1", owner, false),
    ] {
        let location = Coordinates::fleet("s3://bucket/fleet", Some(endpoint), Some(region))
            .unwrap_or_else(|_| panic!("{endpoint}"));
        assert_eq!(
            check_owner_binding(&location, selected).is_ok(),
            admitted,
            "{endpoint} {selected:?}"
        );
    }
}

// Resuming an AWS enrollment requires the owner already selected, before any phase runs.
#[test]
fn resuming_requires_the_enrolled_owner() {
    let state = tempfile::tempdir().unwrap();
    let profile = state.path().join("fleet-bucket");
    std::fs::create_dir(&profile).unwrap();
    std::fs::write(
        profile.join("plan"),
        br#"{"coordinates":{"endpoint":"https://s3.us-east-1.amazonaws.com","region":"us-east-1","bucket":"b","prefix":"fleet/"},"expected_bucket_owner":"012345678901","attachment":"11111111111111111111111111111111","places":[],"recipients":[]}"#,
    )
    .unwrap();
    assert!(check_enrollment(state.path(), Some("012345678901")).is_ok());
    for other in [Some("012345678902"), None] {
        let refused = check_enrollment(state.path(), other).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("different expected bucket owner")
        );
    }
    // An AWS enrollment saved with no owner, before the rule: no retry can repair it.
    std::fs::write(
        profile.join("plan"),
        br#"{"coordinates":{"endpoint":"https://s3.us-east-1.amazonaws.com","region":"us-east-1","bucket":"b","prefix":"fleet/"},"expected_bucket_owner":null,"attachment":"11111111111111111111111111111111","places":[],"recipients":[]}"#,
    )
    .unwrap();
    for retry in [Some("012345678901"), None] {
        let refused = check_enrollment(state.path(), retry).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("predates the AWS-endpoint rule")
        );
    }
}

#[test]
fn malformed_fleet_credential_diagnostic_is_fixed() {
    for document in [
        br#"{"AccessKeyId":"test-id","SecretAccessKey":"key-marker\u0021","Token":"token-marker","Expiration":"never"}"#.as_slice(),
        br#"{"AccessKeyId":"test-id","SecretAccessKey":"key-marker","Token":"token-marker\u0021","Expiration":"never"}"#,
    ] {
        let error = Credential::parse(document)
            .err()
            .expect("an escaped credential must be refused");
        let diagnostic = error.to_string();
        assert!(!diagnostic.contains("key-marker"), "diagnostic contains key material");
        assert!(!diagnostic.contains("token-marker"), "diagnostic contains token material");
        assert_eq!(diagnostic, "invalid sealed Fleet credential document");
    }
}

#[test]
fn fleet_systemctl_child_has_no_operator_aws_credentials() {
    const TEST: &str =
        "operator_cli::fleet_bucket::tests::fleet_systemctl_child_has_no_operator_aws_credentials";
    const DRIVER: &str = "HIRSEL_TEST_SYSTEMCTL_DRIVER";
    const AWS: [&str; 3] = [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
    ];
    if std::env::var_os(DRIVER).is_some() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = tempfile::tempdir().unwrap();
        let probe = scratch.path().join("systemctl");
        std::fs::write(
                &probe,
                "#!/bin/sh\n[ -z \"${AWS_ACCESS_KEY_ID+x}${AWS_SECRET_ACCESS_KEY+x}${AWS_SESSION_TOKEN+x}\" ]\n",
            )
            .unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let status = super::systemctl_command(&probe, "stop").status().unwrap();
        assert!(
            status.success(),
            "systemctl child inherited AWS credentials"
        );
        return;
    }

    let output = hirsel_test_platform::process::command()
        .args(["--exact", TEST])
        .env(DRIVER, "1")
        .envs(AWS.map(|name| (name, "synthetic-operator-credential")))
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
