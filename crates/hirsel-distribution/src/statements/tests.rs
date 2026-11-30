use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Corpus {
    root: String,
    expected_record: serde_json::Value,
    digest: Digest,
    inputs: BTreeMap<String, String>,
    record_expectations: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    op: String,
    input: String,
    expect: String,
    trust: Option<String>,
    pin: Option<Digest>,
    tag: Option<String>,
    previous: Option<u64>,
    now: Option<u64>,
    selector: Option<String>,
    pad: Option<usize>,
    body: Option<String>,
    record: Option<String>,
    history: Option<Vec<String>>,
}

fn exercise(c: &Case, corpus: &Corpus, root: &[u8; 32]) -> Result<()> {
    if c.op == "selector" {
        let selector: crate::selection::Selector = c.input.parse()?;
        let tag = c.tag.as_deref().unwrap().parse()?;
        assert_eq!(selector.to_string(), c.input);
        return require(selector.matches(&tag, ""), "selector class mismatch");
    }
    if c.op == "core" {
        let history = c
            .history
            .iter()
            .flatten()
            .map(|t| t.parse())
            .collect::<Result<Vec<Tag>>>()?;
        return distinct_core(&c.input.parse()?, &history);
    }
    let mut input = corpus.inputs[&c.input].as_bytes().to_vec();
    if let Some(n) = c.pad {
        input.resize(n, b' ');
    }
    let previous = c.previous.unwrap_or(0);
    if c.op == "keys" {
        return Trust::update(root, &input, previous).map(|_| ());
    }
    if c.op == "authorize" {
        use sha2::{Digest as _, Sha256};
        let seed = Sha256::digest(b"Hirsel v2 public fixture root");
        let key = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let payload = Envelope::read(&input)?.open(KEYS, root)?;
        return authorize(&key, &payload).map(|_| ());
    }
    let trust = Trust::update(
        root,
        corpus.inputs[c.trust.as_deref().unwrap_or("keys1")].as_bytes(),
        0,
    )?;
    let tag = c.tag.as_deref().unwrap_or("v2.3.4").parse()?;
    let record_input = c.record.as_deref().unwrap_or("release");
    let (record, digest) = match c.op.as_str() {
        "record" | "worker" => trust.record(&input, &tag, c.pin)?,
        "pointer" => {
            let pointer = trust.pointer(
                &input,
                c.selector.as_deref().unwrap_or("stable"),
                c.now.unwrap_or(150),
                previous,
            )?;
            (
                pointer.record(&trust, corpus.inputs[record_input].as_bytes())?,
                pointer.record_sha256,
            )
        }
        _ => panic!("unknown fixture operation"),
    };
    let expected_record = corpus
        .record_expectations
        .get(if c.op == "pointer" {
            record_input
        } else {
            &c.input
        })
        .unwrap_or(&corpus.expected_record);
    assert_eq!(digest, c.pin.unwrap_or(corpus.digest));
    assert_eq!(&serde_json::to_value(&record).unwrap(), expected_record);
    if let Some(body) = &c.body {
        record.hosts[0].assets[0].verify(body.as_bytes())?;
    }
    Ok(())
}

#[test]
fn signed_release_fixture_table() {
    let corpus: Corpus = serde_json::from_str(include_str!("fixtures/corpus.json")).unwrap();
    let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/oracle.json")).unwrap();
    let root = b64(&corpus.root).unwrap().try_into().unwrap();
    for c in cases {
        let outcome = exercise(&c, &corpus, &root);
        match (outcome, c.expect.as_str()) {
            (Ok(()), "ok") => (),
            (Err(e), reason) if reason != "ok" && e.detail.contains(reason) => (),
            (outcome, reason) => panic!("{} expected {reason}, got {outcome:?}", c.name),
        }
    }
}
