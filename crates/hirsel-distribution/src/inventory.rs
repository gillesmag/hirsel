//! The authenticated member list for one verified release archive.
use crate::{ArchiveLimits, Digest, Failure, Member, Result, fsx, tree::HashWriter};
use rustix::fd::OwnedFd;
use sha2::{Digest as _, Sha256};
use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    os::unix::fs::MetadataExt,
};

pub(crate) const DIRECTORY: &str = "inventories";

fn byte_limit(limits: ArchiveLimits) -> u64 {
    // Six bytes per byte of a JSON-escaped path. Extraction charges all paths
    // and link targets, including full paths of implicitly created directories.
    // The fixed part is largest for an executable regular file plus a comma.
    const ROW: u64 = br#"{"path":"","kind":"file","executable":73,"sha256":"0000000000000000000000000000000000000000000000000000000000000000","group_other_write":18},"#.len() as u64;
    3 + limits.expanded * 6 + limits.members as u64 * ROW
}

pub(crate) fn write(state: &OwnedFd, archive: Digest, members: &[Member]) -> Result<Digest> {
    let limits = ArchiveLimits::default();
    let directory = fsx::owned_dir(state, DIRECTORY, Some(0o700))?.expect("created inventories");
    let name = format!("{archive}.json");
    if let Some(file) = fsx::open_owned_file(&directory, &name)? {
        // A verified archive can be re-admitted after an interrupted publication.
        // Compare the canonical bytes without parsing untrusted prior contents.
        let (found, _) = measure(&file, limits)?;
        let expected = encode(io::sink(), members, limits)?;
        if found != expected {
            return Err(Failure::integrity(format!(
                "archive inventory changed for {archive}"
            )));
        }
        return Ok(expected);
    }
    fsx::write_file(&directory, &name, 0o600, |file| {
        encode(BufWriter::new(file), members, limits)
    })
}

pub(crate) fn read(state: &OwnedFd, archive: Digest, digest: Digest) -> Result<Vec<Member>> {
    let missing = || Failure::integrity(format!("missing or changed inventory for {archive}"));
    let directory = fsx::owned_dir(state, DIRECTORY, None)?.ok_or_else(missing)?;
    let mut file =
        fsx::open_owned_file(&directory, &format!("{archive}.json"))?.ok_or_else(missing)?;
    let limits = ArchiveLimits::default();
    let (found, before) = measure(&file, limits)?;
    if found != digest {
        return Err(missing());
    }
    file.rewind()
        .map_err(fsx::io_failure("rewind generation inventory"))?;
    let inventory: Vec<Member> = serde_json::from_reader(BufReader::new(
        (&file).take(byte_limit(limits) + 1),
    ))
    .map_err(|_| Failure::integrity(format!("invalid generation inventory for {archive}")))?;
    let after = file
        .metadata()
        .map_err(fsx::io_failure("inspect generation inventory"))?;
    let stamp = |meta: &std::fs::Metadata| {
        (
            meta.len(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.mtime(),
            meta.mtime_nsec(),
        )
    };
    if stamp(&before) != stamp(&after) || inventory.len() > limits.members {
        return Err(missing());
    }
    Ok(inventory)
}

fn measure(file: &File, limits: ArchiveLimits) -> Result<(Digest, std::fs::Metadata)> {
    let metadata = file
        .metadata()
        .map_err(fsx::io_failure("inspect generation inventory"))?;
    let limit = byte_limit(limits);
    if metadata.len() > limit {
        return Err(Failure::integrity(
            "generation inventory exceeds its byte limit",
        ));
    }
    let mut hash = Sha256::new();
    let bytes = io::copy(&mut file.take(limit + 1), &mut HashWriter(&mut hash))
        .map_err(fsx::io_failure("hash generation inventory"))?;
    if bytes != metadata.len() || bytes > limit {
        return Err(Failure::integrity(
            "generation inventory changed during verification",
        ));
    }
    Ok((Digest::finish(hash), metadata))
}

fn encode(output: impl Write, members: &[Member], limits: ArchiveLimits) -> Result<Digest> {
    if members.len() > limits.members {
        return Err(Failure::integrity(
            "generation inventory exceeds its member count limit",
        ));
    }
    let mut writer = InventoryWriter {
        output,
        hash: Sha256::new(),
        remaining: byte_limit(limits),
    };
    let failed = |error: serde_json::Error| match error.io_error_kind() {
        Some(io::ErrorKind::FileTooLarge) => {
            Failure::integrity("generation inventory exceeds its byte limit")
        }
        _ => Failure::filesystem("write generation inventory", io::Error::other(error)),
    };
    serde_json::to_writer(&mut writer, members).map_err(failed)?;
    writer
        .write_all(b"\n")
        .map_err(fsx::io_failure("write generation inventory"))?;
    writer
        .flush()
        .map_err(fsx::io_failure("flush generation inventory"))?;
    Ok(Digest::finish(writer.hash))
}

struct InventoryWriter<W> {
    output: W,
    hash: Sha256,
    remaining: u64,
}

impl<W: Write> Write for InventoryWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.output.write(bytes)?;
        self.remaining -= written as u64;
        self.hash.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
