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
        assert_eq!(intent[3], "fixture.test");
        assert_eq!(intent[4], "0");
        assert!(intent[5].is_null());

        let grants = intent[6].as_array().unwrap();
        assert!(grants.contains(&json!(["owner", subject])));
        assert_eq!(subject[0], "ml-dsa-65");
        let key = BASE64.decode(subject[1].as_str().unwrap()).unwrap();
        let signature = BASE64.decode(proof.as_str().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&intent).unwrap();
        assert!(hirsel_core_net::mldsa65::verify_mldsa65(
            &key, &bytes, &signature
        ));

        let claim = json!([
            "hirsel-enroll-v1",
            format!("https://{authority}"),
            "fixture.test",
            grants
        ]);
        let line = format!(
            "hirsel-enroll={}",
            fixture_base32(&Sha256::digest(claim.to_string()))
        );
        assert_eq!(
            self.enroll_document, line,
            "the submitted grants must match the pending proof"
        );
        let evidence = json!([
            "https",
            null,
            null,
            claim,
            [[
                "https://fixture.test/.well-known/hirsel-enroll",
                "100",
                BASE64.encode(&line),
            ]]
        ]);
        let evidence = serde_json::to_vec(&evidence).unwrap();
        let digest = crate::registry_laws::hex(&Sha256::digest(&evidence));
        self.evidence.insert(digest.clone(), evidence);
        self.rows.push(
            serde_json::to_vec(&json!([
                "scope-bind",
                "fixture.test",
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
        (
            200,
            serde_json::to_vec(&json!([format!("{authority}/log"), "0", "1", null])).unwrap(),
        )
    }
}
