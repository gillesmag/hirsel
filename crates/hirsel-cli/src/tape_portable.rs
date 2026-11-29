//! Authenticated transport of the complete operator tape. The final short
//! chunk (possibly empty) authenticates EOF, including at a chunk boundary.
use hirsel_core_ids::ContentHash;
use ring::{aead, hkdf, rand};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MAGIC: &[u8; 8] = b"HTSEAL1\0";
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "sealed tape authentication failed",
    )
}

fn key(salt: &[u8], binding: &[u8]) -> io::Result<aead::LessSafeKey> {
    let path = std::env::var_os("HIRSEL_TAPE_KEY_FILE").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "set HIRSEL_TAPE_KEY_FILE to a 32-byte key file",
        )
    })?;
    let mut file = File::open(path)?;
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a 32-byte tape key",
        ));
    }
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&bytes);
    let info = [MAGIC.as_slice(), binding];
    let okm = prk
        .expand(&info, &aead::CHACHA20_POLY1305)
        .expect("HKDF key size");
    Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
}

fn nonce(index: u64) -> aead::Nonce {
    let mut bytes = [0; 12];
    bytes[4..].copy_from_slice(&index.to_be_bytes());
    aead::Nonce::assume_unique_for_key(bytes)
}

pub(crate) fn seal(
    mut source: impl Read,
    destination: &Path,
    pin: Option<ContentHash>,
) -> io::Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut binding = vec![u8::from(pin.is_some())];
    if let Some(pin) = pin {
        binding.extend(pin.0);
    }
    let salt = rand::generate::<[u8; 32]>(&rand::SystemRandom::new())
        .map_err(|_| io::Error::other("tape salt unavailable"))?
        .expose();
    let key = key(&salt, &binding)?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    output.write_all(MAGIC)?;
    output.write_all(&salt)?;
    output.write_all(&binding)?;
    let mut chunk = Vec::with_capacity(CHUNK + TAG);
    for index in 0..=u64::MAX {
        chunk.clear();
        (&mut source).take(CHUNK as u64).read_to_end(&mut chunk)?;
        let end = chunk.len() < CHUNK;
        key.seal_in_place_append_tag(nonce(index), aead::Aad::from([u8::from(end)]), &mut chunk)
            .map_err(|_| io::Error::other("tape encryption failed"))?;
        output.write_all(&chunk)?;
        if end {
            output.as_file().sync_all()?;
            output.persist_noclobber(destination)?;
            return Ok(());
        }
    }
    Err(io::Error::other("sealed tape nonce space exhausted"))
}

pub(crate) fn open(
    source: &Path,
    directory: &Path,
) -> io::Result<(std::path::PathBuf, Option<ContentHash>)> {
    let mut source_file = File::open(source)?;
    let path = directory.join("recording");
    let mut plain = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    let mut magic = Vec::new();
    (&mut source_file)
        .take(MAGIC.len() as u64)
        .read_to_end(&mut magic)?;
    if magic != MAGIC {
        plain.write_all(&magic)?;
        io::copy(&mut source_file, &mut plain)?;
        return Ok((path, None));
    }
    let mut salt = [0; 32];
    source_file.read_exact(&mut salt)?;
    let mut tag = [0];
    source_file.read_exact(&mut tag)?;
    let mut binding = tag.to_vec();
    let pin = match tag {
        [0] => None,
        [1] => {
            let mut id = [0; 32];
            source_file.read_exact(&mut id)?;
            binding.extend(id);
            Some(ContentHash(id))
        }
        _ => return Err(invalid()),
    };
    let key = key(&salt, &binding)?;
    let mut chunk = Vec::with_capacity(CHUNK + TAG);
    for index in 0..=u64::MAX {
        chunk.clear();
        (&mut source_file)
            .take((CHUNK + TAG) as u64)
            .read_to_end(&mut chunk)?;
        let end = chunk.len() < CHUNK + TAG;
        let bytes = key
            .open_in_place(nonce(index), aead::Aad::from([u8::from(end)]), &mut chunk)
            .map_err(|_| invalid())?;
        plain.write_all(bytes)?;
        if end {
            return Ok((path, pin));
        }
    }
    Err(invalid())
}
