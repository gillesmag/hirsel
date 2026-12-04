//! HCL2 worker request framing and canonical library facts.
use super::{CheckLibraryCaps, CheckLibraryRequest, HistoryRow};
use hirsel_core_ids::ContentHash;
use serde_json::Value;
use std::fmt;
use std::io::{self, BufRead, Read, Write};

#[cfg(test)]
#[path = "../tests/library_wire.rs"]
mod tests;

pub const WIRE_MAGIC: &[u8; 4] = b"HCL2";
pub const UNSUPPORTED_PREFIX: &str = "check_library: unsupported: ";
pub const LIMIT_INPUT_PREFIX: &str = "check_library: limit: input: ";
pub const LIMIT_OUTPUT_PREFIX: &str = "check_library: limit: output: ";
/// A package's minimum Hirsel above the worker's toolchain: `<required> <running>`.
pub const MINIMUM_PREFIX: &str = "check_library: min-hirsel: ";

pub const ID_PREFIX: &str = "check_library: compiler_id: ";
/// An accepted worker's last diagnostic line: the source files it checked.
pub const CHECKED_PREFIX: &str = "check_library: checked source files: ";
/// The directory of package images the supervisor accepted, by image key.
pub const IMAGES_ENV: &str = "HIRSEL_CHECK_IMAGES";
/// The directory this worker produces its missing package images in.
pub const STAGING_ENV: &str = "HIRSEL_CHECK_STAGING";

pub enum Failure {
    Rejected(String),
    Unsupported(String),
    Minimum { required: String, running: String },
    InputLimit(String),
    OutputLimit(String),
    Unavailable(String),
}

pub struct WireHistory<R> {
    pub origin: String,
    pub identity: String,
    pub version: String,
    pub root: R,
}

fn read_exact_or_reject(reader: &mut impl Read, buf: &mut [u8], what: &str) -> Result<(), Failure> {
    reader
        .read_exact(buf)
        .map_err(|e| Failure::Rejected(format!("truncated request while reading {what}: {e}")))
}

fn read_u32(reader: &mut impl Read, what: &str) -> Result<u32, Failure> {
    let mut buf = [0u8; 4];
    read_exact_or_reject(reader, &mut buf, what)?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64(reader: &mut impl Read, what: &str) -> Result<u64, Failure> {
    let mut buf = [0u8; 8];
    read_exact_or_reject(reader, &mut buf, what)?;
    Ok(u64::from_le_bytes(buf))
}

fn read_root<R: From<[u8; 32]>>(reader: &mut impl Read, what: &str) -> Result<R, Failure> {
    let mut buf = [0u8; 32];
    read_exact_or_reject(reader, &mut buf, what)?;
    Ok(R::from(buf))
}

fn read_bounded_bytes(
    reader: &mut impl Read,
    len: u64,
    per_entry_limit: usize,
    total: &mut usize,
    total_limit: usize,
    what: &str,
) -> Result<Vec<u8>, Failure> {
    if len > per_entry_limit as u64 {
        return Err(Failure::InputLimit(format!(
            "{what} length {len} exceeds {per_entry_limit} bytes"
        )));
    }
    let len = len as usize;
    let next_total = total.checked_add(len).ok_or_else(|| {
        Failure::InputLimit(format!("total input bytes exceed {total_limit} bytes"))
    })?;
    if next_total > total_limit {
        return Err(Failure::InputLimit(format!(
            "total {what} bytes {next_total} exceed {total_limit} bytes"
        )));
    }
    *total = next_total;
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| Failure::Unavailable("out of memory while reserving input buffer".into()))?;
    buf.resize(len, 0);
    read_exact_or_reject(reader, &mut buf, what)?;
    Ok(buf)
}

fn read_history_string(
    reader: &mut impl Read,
    history_bytes: &mut usize,
    history_limit: usize,
    what: &str,
) -> Result<String, Failure> {
    let len = read_u32(reader, what)? as usize;
    let added = 4usize.checked_add(len).ok_or_else(|| {
        Failure::InputLimit(format!("history metadata exceeds {history_limit} bytes"))
    })?;
    let next = history_bytes.checked_add(added).ok_or_else(|| {
        Failure::InputLimit(format!("history metadata exceeds {history_limit} bytes"))
    })?;
    if next > history_limit {
        return Err(Failure::InputLimit(format!(
            "history metadata size {next} exceeds {history_limit} bytes"
        )));
    }
    *history_bytes = next;
    let mut buf = vec![0u8; len];
    read_exact_or_reject(reader, &mut buf, what)?;
    String::from_utf8(buf)
        .map_err(|_| Failure::Rejected(format!("invalid UTF-8 in history {what}")))
}

pub fn read_wire_request<R: From<[u8; 32]> + Copy>(
    mut reader: impl Read,
    mut consume: impl FnMut(R, Vec<u8>) -> Result<(), Failure>,
) -> Result<(R, Vec<WireHistory<R>>, usize), Failure> {
    let mut magic = [0u8; 4];
    read_exact_or_reject(&mut reader, &mut magic, "request magic")?;
    if &magic != WIRE_MAGIC {
        return Err(Failure::Rejected(
            "invalid check_library request magic".into(),
        ));
    }
    // The supervisor writes the limits before copying any request fields.
    let mut size = |field| {
        usize::try_from(read_u64(&mut reader, field)?)
            .map_err(|_| Failure::InputLimit(format!("{field} exceeds the address space")))
    };
    let content_limit = size("per-package byte limit")?;
    let archive_limit = size("aggregate byte limit")?;
    let package_limit = size("package count limit")?;
    let history_limit = size("history byte limit")?;
    let reply_limit = size("reply byte limit")?;
    if content_limit > archive_limit {
        return Err(Failure::InputLimit(
            "per-package limit exceeds aggregate limit".into(),
        ));
    }
    let head_root = read_root(&mut reader, "head root")?;
    let head_len = read_u64(&mut reader, "head length")?;
    let mut total_content = 0usize;
    let head_bytes = read_bounded_bytes(
        &mut reader,
        head_len,
        content_limit,
        &mut total_content,
        archive_limit,
        "head content",
    )?;
    consume(head_root, head_bytes)?;
    let closure_count = read_u32(&mut reader, "closure count")? as usize;
    if closure_count >= package_limit {
        return Err(Failure::InputLimit(format!(
            "package count {} exceeds limit of {package_limit}",
            closure_count.saturating_add(1)
        )));
    }
    for index in 0..closure_count {
        let root = read_root(&mut reader, "closure root")?;
        let len = read_u64(&mut reader, "closure content length")?;
        let bytes = read_bounded_bytes(
            &mut reader,
            len,
            content_limit,
            &mut total_content,
            archive_limit,
            &format!("closure[{index}] content"),
        )?;
        consume(root, bytes)?;
    }
    let history_count = read_u32(&mut reader, "history count")? as usize;
    let mut history_bytes = 4usize;
    let min_row_bytes = history_count.saturating_mul(44);
    if history_bytes.saturating_add(min_row_bytes) > history_limit {
        return Err(Failure::InputLimit(format!(
            "history count {history_count} exceeds {history_limit} byte metadata limit"
        )));
    }
    let mut history = Vec::with_capacity(history_count);
    for _ in 0..history_count {
        let origin = read_history_string(&mut reader, &mut history_bytes, history_limit, "origin")?;
        let identity =
            read_history_string(&mut reader, &mut history_bytes, history_limit, "identity")?;
        let version =
            read_history_string(&mut reader, &mut history_bytes, history_limit, "version")?;
        history_bytes = history_bytes.checked_add(32).ok_or_else(|| {
            Failure::InputLimit(format!("history metadata exceeds {history_limit} bytes"))
        })?;
        if history_bytes > history_limit {
            return Err(Failure::InputLimit(format!(
                "history metadata exceeds {history_limit} bytes"
            )));
        }
        let root = read_root(&mut reader, "history root")?;
        history.push(WireHistory {
            origin,
            identity,
            version,
            root,
        });
    }
    let mut trailing = [0u8; 1];
    match reader.read(&mut trailing) {
        Ok(0) => {}
        Ok(_) => {
            return Err(Failure::Rejected(
                "trailing bytes in check_library request".into(),
            ));
        }
        Err(error) => {
            return Err(Failure::Rejected(format!(
                "failed reading end of request: {error}"
            )));
        }
    }
    Ok((head_root, history, reply_limit))
}

pub fn write_wire_request(
    writer: &mut impl Write,
    request: &CheckLibraryRequest<'_>,
    caps: CheckLibraryCaps,
) -> io::Result<()> {
    write_wire_packages(
        writer,
        PackageInput::bytes(request.root, request.content),
        request
            .closure
            .iter()
            .map(|entry| PackageInput::bytes(entry.root, entry.content)),
        caps,
        |writer, package| package.write(writer, false),
    )?;
    write_wire_history(writer, request.history)
}

// The reader supplies the expanded bytes for one advertised extent.
pub(super) struct PackageInput<R> {
    pub(super) root: ContentHash,
    pub(super) len: u64,
    pub(super) source: R,
}

impl<'a> PackageInput<&'a [u8]> {
    fn bytes(root: ContentHash, source: &'a [u8]) -> Self {
        Self {
            root,
            len: source.len() as u64,
            source,
        }
    }
}

impl<R: BufRead> PackageInput<R> {
    pub(super) fn write(mut self, writer: &mut impl Write, flush_chunks: bool) -> io::Result<()> {
        writer.write_all(&self.root.0)?;
        writer.write_all(&self.len.to_le_bytes())?;
        let mut left = self.len;
        loop {
            let bytes = match self.source.fill_buf() {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            let count = bytes.len();
            if count as u64 > left {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "trailing package source bytes",
                ));
            }
            if count == 0 {
                return if left == 0 {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated package source",
                    ))
                };
            }
            writer.write_all(bytes)?;
            if flush_chunks {
                writer.flush()?;
            }
            self.source.consume(count);
            left -= count as u64;
        }
    }
}

pub(super) fn write_wire_packages<W: Write, P>(
    writer: &mut W,
    head: P,
    closure: impl ExactSizeIterator<Item = P>,
    caps: CheckLibraryCaps,
    mut write: impl FnMut(&mut W, P) -> io::Result<()>,
) -> io::Result<()> {
    writer.write_all(WIRE_MAGIC)?;
    for value in [
        caps.max_raw_content_bytes,
        caps.max_total_content_bytes,
        caps.max_packages as u64,
        caps.max_history_metadata_bytes,
        caps.output_bytes,
    ] {
        writer.write_all(&value.to_le_bytes())?;
    }
    write(writer, head)?;
    writer.write_all(&(closure.len() as u32).to_le_bytes())?;
    for package in closure {
        write(writer, package)?;
    }
    Ok(())
}

pub(super) fn write_wire_history(
    writer: &mut impl Write,
    history: &[HistoryRow],
) -> io::Result<()> {
    writer.write_all(&(history.len() as u32).to_le_bytes())?;
    for row in history {
        writer.write_all(&(row.origin.len() as u32).to_le_bytes())?;
        writer.write_all(row.origin.as_bytes())?;
        writer.write_all(&(row.identity.len() as u32).to_le_bytes())?;
        writer.write_all(row.identity.as_bytes())?;
        writer.write_all(&(row.version.len() as u32).to_le_bytes())?;
        writer.write_all(row.version.as_bytes())?;
        writer.write_all(&row.root.0)?;
    }
    writer.flush()
}

/// Format a [`serde_json::Value`] as RFC 8785 canonical UTF-8 JSON with no
/// trailing newline.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out).expect("writing to a String");
    out
}

/// Size the canonical result before reserving the worker reply.
pub fn bounded_canonical_json(value: &Value, limit: usize) -> Result<Vec<u8>, Failure> {
    struct Size {
        bytes: usize,
        limit: usize,
    }
    impl fmt::Write for Size {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.bytes = self
                .bytes
                .checked_add(s.len())
                .filter(|n| *n <= self.limit)
                .ok_or(fmt::Error)?;
            Ok(())
        }
    }
    let mut size = Size { bytes: 0, limit };
    write_canonical(value, &mut size)
        .map_err(|_| Failure::OutputLimit(format!("canonical reply exceeds {limit} bytes")))?;
    let mut out = String::with_capacity(size.bytes);
    write_canonical(value, &mut out).expect("writing to a String");
    Ok(out.into_bytes())
}

fn write_canonical(value: &Value, out: &mut impl fmt::Write) -> fmt::Result {
    match value {
        Value::Null => out.write_str("null"),
        Value::Bool(true) => out.write_str("true"),
        Value::Bool(false) => out.write_str("false"),
        Value::Number(number) => {
            if let Some(u) = number.as_u64() {
                write!(out, "{u}")
            } else if let Some(i) = number.as_i64() {
                write!(out, "{i}")
            } else {
                out.write_str(&number.to_string())
            }
        }
        Value::String(text) => write_canonical_string(text, out),
        Value::Array(items) => {
            out.write_char('[')?;
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.write_char(',')?;
                }
                write_canonical(item, out)?;
            }
            out.write_char(']')
        }
        Value::Object(map) => {
            out.write_char('{')?;
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            for (index, (key, val)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.write_char(',')?;
                }
                write_canonical_string(key, out)?;
                out.write_char(':')?;
                write_canonical(val, out)?;
            }
            out.write_char('}')
        }
    }
}

fn write_canonical_string(text: &str, out: &mut impl fmt::Write) -> fmt::Result {
    out.write_char('"')?;
    for ch in text.chars() {
        match ch {
            '"' => out.write_str("\\\""),
            '\\' => out.write_str("\\\\"),
            '\u{08}' => out.write_str("\\b"),
            '\u{09}' => out.write_str("\\t"),
            '\u{0a}' => out.write_str("\\n"),
            '\u{0c}' => out.write_str("\\f"),
            '\u{0d}' => out.write_str("\\r"),
            c if (c as u32) < 0x20 => {
                write!(out, "\\u{:04x}", c as u32)
            }
            c => out.write_char(c),
        }?;
    }
    out.write_char('"')
}
