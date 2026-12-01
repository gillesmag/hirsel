//! ML6: NIST ACVP's pure ML-DSA-65 groups (keyGen tgId 2, sigGen tgIds 3, 10,
//! 15 and 22, sigVer tgIds 3 and 10). Their private keys are expanded `sk`
//! values and most contexts are nonempty, so they run here, below `core`.

use super::verify_mldsa65;
use libcrux_ml_dsa::ml_dsa_65::{
    MLDSA65Signature, MLDSA65SigningKey, MLDSA65VerificationKey, portable,
};
use serde_json::Value;

const KEY_GEN: (&str, &str) = (
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-keyGen-FIPS204/prompt.json"
    ),
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-keyGen-FIPS204/expectedResults.json"
    ),
);
const SIG_GEN: (&str, &str) = (
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigGen-FIPS204/prompt.json"
    ),
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigGen-FIPS204/expectedResults.json"
    ),
);
const SIG_VER: (&str, &str) = (
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigVer-FIPS204/prompt.json"
    ),
    include_str!(
        "../../../../core/core/tests/vectors/mldsa65/acvp/ML-DSA-sigVer-FIPS204/expectedResults.json"
    ),
);

fn hex(value: &Value) -> Vec<u8> {
    let text = value.as_str().expect("hex string");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex digit"))
        .collect()
}

fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    bytes.try_into().expect("ACVP field length")
}

/// Each prompt case with its expected result, named by `(tgId, tcId)`.
fn cases((prompt, expected): (&str, &str)) -> Vec<((u64, u64), Value, Value, Value)> {
    let prompt: Value = serde_json::from_str(prompt).expect("prompt.json");
    let expected: Value = serde_json::from_str(expected).expect("expectedResults.json");
    let mut out = Vec::new();
    for (group, results) in prompt["testGroups"]
        .as_array()
        .expect("groups")
        .iter()
        .zip(expected["testGroups"].as_array().expect("groups"))
    {
        assert_eq!(group["tgId"], results["tgId"]);
        for (test, result) in group["tests"]
            .as_array()
            .expect("tests")
            .iter()
            .zip(results["tests"].as_array().expect("tests"))
        {
            assert_eq!(test["tcId"], result["tcId"]);
            let id = (
                group["tgId"].as_u64().expect("tgId"),
                test["tcId"].as_u64().expect("tcId"),
            );
            out.push((id, group.clone(), test.clone(), result.clone()));
        }
    }
    out
}

#[test]
fn ml6_acvp() {
    let mut failed = Vec::new();
    for (id, _, test, result) in cases(KEY_GEN) {
        let pair = portable::generate_key_pair(array(&hex(&test["seed"])));
        if pair.verification_key.as_slice() != hex(&result["pk"]).as_slice()
            || pair.signing_key.as_slice() != hex(&result["sk"]).as_slice()
        {
            failed.push(("keyGen", id));
        }
    }
    for (id, group, test, result) in cases(SIG_GEN) {
        let key = MLDSA65SigningKey::new(array(&hex(&test["sk"])));
        let msg = hex(&test["message"]);
        // Deterministic groups sign with 32 zero bytes of randomness (FIPS 204 §3.4).
        let rnd = test.get("rnd").map_or([0; 32], |rnd| array(&hex(rnd)));
        let signed = if group["signatureInterface"] == "internal" {
            portable::sign_internal(&key, &msg, rnd)
        } else {
            portable::sign(&key, &msg, &hex(&test["context"]), rnd)
        };
        if signed.map(|sig| sig.as_slice().to_vec()).ok() != Some(hex(&result["signature"])) {
            failed.push(("sigGen", id));
        }
    }
    for (id, group, test, result) in cases(SIG_VER) {
        let (pk, msg, sig) = (
            hex(&test["pk"]),
            hex(&test["message"]),
            hex(&test["signature"]),
        );
        let verdict = if group["signatureInterface"] == "internal" {
            portable::verify_internal(
                &MLDSA65VerificationKey::new(array(&pk)),
                &msg,
                &MLDSA65Signature::new(array(&sig)),
            )
            .is_ok()
        } else {
            match hex(&test["context"]) {
                context if context.is_empty() => verify_mldsa65(&pk, &msg, &sig),
                context => portable::verify(
                    &MLDSA65VerificationKey::new(array(&pk)),
                    &msg,
                    &context,
                    &MLDSA65Signature::new(array(&sig)),
                )
                .is_ok(),
            }
        };
        if Some(verdict) != result["testPassed"].as_bool() {
            failed.push(("sigVer", id));
        }
    }
    assert_eq!(
        failed,
        [],
        "ACVP cases that disagree, as (mode, (tgId, tcId))"
    );
}
