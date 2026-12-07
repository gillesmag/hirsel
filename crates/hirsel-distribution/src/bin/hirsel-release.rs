hirsel_guard::install!();

use hirsel_distribution::{
    ArchiveLimits, Tag,
    statements::{self, ENVELOPE_LIMIT, Trust},
    verify_archive,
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

const USAGE: &str = concat!(
    "usage: hirsel-release authorize ROOT_DER PAYLOAD",
    " | compare-tags LEFT RIGHT",
    " | check-core TAG [TAGGED...]",
    " | inspect-keys ROOT_PUB KEYS",
    " | sign-record ROOT_PUB KEYS KEY_DER TAG PAYLOAD",
    " | inspect-record ROOT_PUB KEYS TAG RECORD",
    " | compare-records ROOT_PUB KEYS TAG BEFORE AFTER",
    " | verify-record ROOT_PUB KEYS TAG PAYLOAD_SHA256 RECORD",
    " | sign-pointer ROOT_PUB KEYS KEY_DER SELECTOR NOW PREVIOUS PAYLOAD RECORD",
    " | inspect-pointer ROOT_PUB KEYS SELECTOR NOW PREVIOUS POINTER",
    " | verify-pointer ROOT_PUB KEYS SELECTOR NOW PREVIOUS POINTER RECORD",
    " | verify-archive ROOT_PUB KEYS TAG PAYLOAD_SHA256 RECORD HOST ARCHIVE",
    " | sign-docs ROOT_PUB KEYS KEY_DER PAYLOAD",
    " | verify-docs ROOT_PUB KEYS TAG COMPILER_SHA256 MANIFEST",
);

fn load_record(
    root: &str,
    keys: &str,
    tag: &str,
    expected: Option<&str>,
    path: &str,
) -> Result<(statements::Record, hirsel_distribution::Digest)> {
    let tag = Tag::try_from(tag.to_owned())?;
    let expected = expected.map(str::parse).transpose()?;
    Ok(trust(root, keys)?.record(&read(path, ENVELOPE_LIMIT)?, &tag, expected)?)
}

fn run(args: &[String]) -> Result<()> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let output = match args.as_slice() {
        ["compare-tags", left, right] => {
            let left = Tag::try_from(left.to_string())?;
            let right = Tag::try_from(right.to_string())?;
            serde_json::to_vec(&(left.cmp_catalog(&right) as i8))?
        }
        ["check-core", tag, tagged @ ..] => {
            let tagged = tagged
                .iter()
                .map(|t| Tag::try_from(t.to_string()))
                .collect::<hirsel_distribution::Result<Vec<_>>>()?;
            statements::distinct_core(&Tag::try_from(tag.to_string())?, &tagged)?;
            Vec::new()
        }
        ["inspect-keys", root, keys] => serde_json::to_vec(&trust(root, keys)?.sequence)?,
        ["authorize", key, payload] => {
            statements::authorize(&private(key)?, &read(payload, ENVELOPE_LIMIT)?)?
        }
        ["sign-record", root, keys, key, tag, payload] => statements::sign_record(
            &trust(root, keys)?,
            &private(key)?,
            &read(payload, ENVELOPE_LIMIT)?,
            &Tag::try_from(tag.to_string())?,
        )?,
        ["compare-records", root, keys, tag, before, after] => {
            let (before, _) = load_record(root, keys, tag, None, before)?;
            let (after, _) = load_record(root, keys, tag, None, after)?;
            serde_json::to_vec(&after.appends(&before))?
        }
        ["inspect-record", root, keys, tag, record] => {
            let (record, digest) = load_record(root, keys, tag, None, record)?;
            serde_json::to_vec(&serde_json::json!({"record": record, "record_sha256": digest}))?
        }
        ["verify-record", root, keys, tag, digest, record] => {
            let (verified, _) = load_record(root, keys, tag, Some(digest), record)?;
            serde_json::to_vec(&verified)?
        }
        [
            "sign-pointer",
            root,
            keys,
            key,
            selector,
            now,
            previous,
            payload,
            record,
        ] => statements::sign_pointer(
            &trust(root, keys)?,
            &private(key)?,
            &read(payload, ENVELOPE_LIMIT)?,
            selector,
            now.parse()?,
            previous.parse()?,
            &read(record, ENVELOPE_LIMIT)?,
        )?,
        [
            "inspect-pointer",
            root,
            keys,
            selector,
            now,
            previous,
            pointer,
        ] => {
            let verified = trust(root, keys)?.pointer(
                &read(pointer, ENVELOPE_LIMIT)?,
                selector,
                now.parse()?,
                previous.parse()?,
            )?;
            serde_json::to_vec(&verified)?
        }
        [
            "verify-pointer",
            root,
            keys,
            selector,
            now,
            previous,
            pointer,
            record,
        ] => {
            let trust = trust(root, keys)?;
            let pointer = trust.pointer(
                &read(pointer, ENVELOPE_LIMIT)?,
                selector,
                now.parse()?,
                previous.parse()?,
            )?;
            pointer.record(&trust, &read(record, ENVELOPE_LIMIT)?)?;
            serde_json::to_vec(&pointer)?
        }
        [
            "verify-archive",
            root,
            keys,
            tag,
            digest,
            record,
            host,
            archive,
        ] => {
            let (record, _) = load_record(root, keys, tag, Some(digest), record)?;
            let host = record
                .hosts
                .into_iter()
                .find(|entry| entry.host == *host)
                .ok_or("requested host absent from signed record")?;
            let mut file = File::open(archive)?;
            if file.metadata()?.len() != host.size {
                return Err("compressed archive size differs from signed record".into());
            }
            verify_archive(&mut file, host.sha256, ArchiveLimits::default())?;
            serde_json::to_vec(&host)?
        }
        ["sign-docs", root, keys, key, payload] => statements::sign_docs_manifest(
            &trust(root, keys)?,
            &private(key)?,
            &read(payload, ENVELOPE_LIMIT)?,
        )?,
        ["verify-docs", root, keys, tag, compiler_sha256, manifest] => {
            let (verified, _) = trust(root, keys)?.verify_docs_manifest(
                &read(manifest, ENVELOPE_LIMIT)?,
                &Tag::try_from(tag.to_string())?,
                compiler_sha256.parse()?,
            )?;
            serde_json::to_vec(&verified)?
        }
        _ => return Err(USAGE.into()),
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
