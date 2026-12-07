impl State {
    fn post_status(
        &mut self,
        authority: &str,
        intent: Value,
        subject: Value,
        proof: Value,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut body = body;
        if intent[2] == "advise" {
            let osv = item(&mut body);
            let digest = crate::registry_laws::hex(&Sha256::digest(osv));
            assert_eq!(intent[6][1][1], digest);
            self.evidence.insert(digest, osv.to_vec());
        }
        assert!(body.is_empty());
        assert_eq!(intent[0], "hirsel-intent-v1");
        assert_eq!(intent[1], format!("https://{authority}"));
        assert_eq!(intent[3], "fixture.test");
        let legal = intent[2] == "takedown";
        assert_eq!(intent[4], if legal { "0" } else { "1" });
        assert_eq!(intent[5], "aa".repeat(32));
        assert_eq!(subject[0], "ed25519");
        if legal {
            assert_eq!(
                subject,
                key_subject(
                    Ed25519KeyPair::from_seed_unchecked(&[42; 32])
                        .unwrap()
                        .public_key()
                        .as_ref()
                )
            );
        } else {
            assert_eq!(self.scope().unwrap().1, vec![json!(["owner", subject])]);
        }
        let key = BASE64.decode(subject[1].as_str().unwrap()).unwrap();
        let signature = BASE64.decode(proof.as_str().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&intent).unwrap();
        UnparsedPublicKey::new(&ED25519, &key)
            .verify(&bytes, &signature)
            .unwrap();
        let digest = crate::registry_laws::hex(&Sha256::digest(&bytes));
        if legal {
            self.evidence.insert(digest.clone(), bytes);
            if let Some((index, _)) = self.status_rows.iter().enumerate().find(|(_, raw)| {
                let row: Value = serde_json::from_slice(raw).unwrap();
                row[0] == "takedown" && row[6][1] == digest
            }) {
                return (
                    200,
                    serde_json::to_vec(&json!([
                        format!("{authority}/status"),
                        index.to_string(),
                        (index + 1).to_string(),
                        intent[5],
                    ]))
                    .unwrap(),
                );
            }
        }
        let predecessor = self.status_rows.last().map(|row| {
            crate::registry_laws::hex(&Sha256::new().chain_update([0]).chain_update(row).finalize())
        });
        assert_eq!(intent[6][0], json!(predecessor));
        let payload = intent[6][1].as_array().unwrap();
        let mut row = vec![intent[2].clone(), intent[5].clone(), intent[6][0].clone()];
        row.extend(payload.iter().cloned());
        row.push(json!("200"));
        row.push(json!([subject, digest, null, proof]));
        let index = self.status_rows.len();
        self.status_rows.push(serde_json::to_vec(&row).unwrap());
        if legal {
            return (503, br#"["unavailable"]"#.to_vec());
        }
        (
            200,
            serde_json::to_vec(&json!([
                format!("{authority}/status"),
                index.to_string(),
                (index + 1).to_string(),
                intent[5],
            ]))
            .unwrap(),
        )
    }

    fn status_object(&self, authority: &str, path: &str) -> (u16, Vec<u8>) {
        let rows = &self.status_rows;
        if path == "/status/checkpoint" {
            return (
                200,
                note(
                    authority,
                    Log::Status,
                    rows.len() as u64,
                    merkle(rows),
                    None,
                ),
            );
        }
        for size in 1..=rows.len() {
            if path == format!("/status/tile/entries/000.p/{size}") {
                let mut bytes = bundle(&rows[..size]);
                if self.corrupt_status_bundle {
                    *bytes.last_mut().unwrap() ^= 1;
                }
                return (200, bytes);
            }
            if path == format!("/status/tile/0/000.p/{size}") {
                return (
                    200,
                    rows[..size]
                        .iter()
                        .flat_map(|row| merkle(std::slice::from_ref(row)))
                        .collect(),
                );
            }
        }
        panic!("unexpected status fixture request {path}");
    }
}
