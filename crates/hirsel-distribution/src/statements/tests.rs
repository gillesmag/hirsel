use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Corpus {
    root: String,
    expected_record: serde_json::Value,
    digest: Digest,
    inputs: BTreeMap<String, String>,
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
}

fn exercise(c: &Case, corpus: &Corpus, root: &[u8; 32]) -> Result<()> {
    let mut input = corpus.inputs[&c.input].as_bytes().to_vec();
    if let Some(n) = c.pad {
        input.resize(n, b' ');
    }
    let previous = c.previous.unwrap_or(0);
    if c.op == "keys" {
        return Trust::update(root, &input, previous).map(|_| ());
    }
    let trust = Trust::update(
        root,
        corpus.inputs[c.trust.as_deref().unwrap_or("keys1")].as_bytes(),
        0,
    )?;
    let tag = c.tag.as_deref().unwrap_or("v2.3.4").parse()?;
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
                pointer.record(&trust, corpus.inputs["release"].as_bytes())?,
                pointer.record_sha256,
            )
        }
        _ => panic!("unknown fixture operation"),
    };
    assert_eq!(digest, corpus.digest);
    assert_eq!(
        serde_json::to_value(&record).unwrap(),
        corpus.expected_record
    );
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
