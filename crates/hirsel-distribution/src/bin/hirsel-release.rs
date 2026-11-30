hirsel_guard::install!();

use hirsel_distribution::{
    Tag,
    statements::{self, ENVELOPE_LIMIT, Trust},
};
use ring::signature::Ed25519KeyPair;
use std::{
    env,
    error::Error,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn read(path: &str, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err("input exceeds release size limit".into());
    }
    Ok(bytes)
}

fn private(path: &str) -> Result<Ed25519KeyPair> {
    let file = File::open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.permissions().mode() & 0o077 != 0 || info.len() > 1024 {
        return Err("expected private PKCS#8 DER file with owner-only permissions".into());
    }
    let mut der = Vec::new();
    file.take(1025).read_to_end(&mut der)?;
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der)
        .map_err(|_| "invalid Ed25519 PKCS#8 key".into())
}

fn trust(root: &str, keys: &str) -> Result<Trust> {
    let public = read(root, 32)?
        .try_into()
        .map_err(|_| "expected raw Ed25519 public key")?;
    Ok(Trust::update(&public, &read(keys, ENVELOPE_LIMIT)?, 0)?)
}

fn run(args: &[String]) -> Result<()> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let output = match args.as_slice() {
        ["authorize", key, payload] => statements::authorize(&private(key)?, &read(payload,ENVELOPE_LIMIT)?)?,
        ["sign-record", root, keys, key, tag, payload] => statements::sign_record(
            &trust(root,keys)?, &private(key)?, &read(payload,ENVELOPE_LIMIT)?, &Tag::try_from(tag.to_string())?)?,
        ["verify-record",root,keys,tag,digest,record] => {
            let (verified,_) = trust(root,keys)?.record(&read(record,ENVELOPE_LIMIT)?,&Tag::try_from(tag.to_string())?,Some(digest.parse()?))?;
            serde_json::to_vec(&verified)?
        }
        ["verify-pointer",root,keys,selector,now,previous,pointer,record] => {
            let trust = trust(root,keys)?;
            let p = trust.pointer(&read(pointer,ENVELOPE_LIMIT)?,selector,now.parse()?,previous.parse()?)?;
            p.record(&trust,&read(record,ENVELOPE_LIMIT)?)?;
            serde_json::to_vec(&p)?
        }
        _ => return Err("usage: hirsel-release authorize ROOT_DER PAYLOAD | sign-record ROOT_PUB KEYS KEY_DER TAG PAYLOAD | verify-record ROOT_PUB KEYS TAG PAYLOAD_SHA256 RECORD | verify-pointer ROOT_PUB KEYS SELECTOR NOW PREVIOUS POINTER RECORD".into()),
    };
    io::stdout().lock().write_all(&output)?;
    Ok(())
}

fn main() {
    if let Err(error) = run(&env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("hirsel-release: {error}");
        std::process::exit(1);
    }
}
