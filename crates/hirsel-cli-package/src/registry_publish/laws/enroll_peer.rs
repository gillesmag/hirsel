impl State {
    fn post_enrollment(
        &mut self,
        authority: &str,
        intent: Value,
        subject: Value,
        proof: Value,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        assert!(self.rows.is_empty());
        assert!(body.is_empty());
        assert_eq!(intent[0], "hirsel-intent-v1");
        assert_eq!(intent[1], format!("https://{authority}"));
        let scope = intent[3].as_str().unwrap();
        assert_eq!(intent[4], "0");
        assert!(intent[5].is_null());

        let grants = intent[6].as_array().unwrap();
        assert!(
            grants
                .windows(2)
                .all(|pair| pair[0][1].to_string() < pair[1][1].to_string())
        );
        assert!(grants.iter().any(|grant| grant[1] == subject));
        let key = BASE64.decode(subject[1].as_str().unwrap()).unwrap();
        let signature = BASE64.decode(proof.as_str().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&intent).unwrap();
        match subject[0].as_str().unwrap() {
            "ml-dsa-65" => assert!(hirsel_core_net::mldsa65::verify_mldsa65(
                &key, &bytes, &signature
            )),
            "ed25519" => UnparsedPublicKey::new(&ED25519, &key)
                .verify(&bytes, &signature)
                .unwrap(),
            kind => panic!("unsupported fixture signer {kind}"),
        }

        let claim = json!([
            "hirsel-enroll-v1",
            format!("https://{authority}"),
            scope,
            grants
        ]);
        let evidence = if let Some(fingerprint) = scope.strip_prefix("k.hirsel.ai/") {
            let wire = intent[6].to_string();
            let digest =
                hirsel_core_ids::ContentHash::of_parts("hirsel.key-scope.v1", [wire.as_bytes()]);
            assert_eq!(fingerprint, &fixture_base32(&digest.0)[..26]);
            json!(["self-certified", null, null, claim, []])
        } else {
            let line = format!(
                "hirsel-enroll={}",
                fixture_base32(&Sha256::digest(claim.to_string()))
            );
            assert_eq!(
                self.enroll_document, line,
                "submitted grants must match the pending proof"
            );
            json!([
                "https",
                null,
                null,
                claim,
                [[
                    "https://fixture.test/.well-known/hirsel-enroll",
                    "100",
                    BASE64.encode(&line),
                ]]
            ])
        };
        let evidence = serde_json::to_vec(&evidence).unwrap();
        let digest = crate::registry_laws::hex(&Sha256::digest(&evidence));
        self.evidence.insert(digest.clone(), evidence);
        self.rows.push(
            serde_json::to_vec(&json!([
                "scope-bind",
                scope,
                grants,
                digest,
                "100",
                [
                    subject,
                    crate::registry_laws::hex(&Sha256::digest(&bytes)),
                    null,
                    proof
                ],
            ]))
            .unwrap(),
        );
        if std::mem::take(&mut self.lose_enrollment_reply) {
            return (503, br#"["unavailable"]"#.to_vec());
        }
        (
            200,
            serde_json::to_vec(&json!([format!("{authority}/log"), "0", "1", null])).unwrap(),
        )
    }
}
