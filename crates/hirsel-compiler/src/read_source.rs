//! Supervisor protocol for reading one member of a canonical C archive.
use crate::{Caps, CheckLibraryCaps, Limit, Refusal, Service, worker};
use std::io::{self, Read, Write};
use std::sync::atomic::AtomicBool;

pub const WORKER_ARG: &str = "__read-source";
/// The largest operation descriptor is two window coordinates plus a PACK path.
pub const MAX_REQUEST: usize = 1 + 16 + 1024;
pub const INDEX_FILES: i32 = 78;
pub const INDEX_BYTES: i32 = 79;
pub const INDEX_FILE_BYTES: i32 = 80;
pub const INDEX_LINE_BYTES: i32 = 81;
pub const INDEX_LINES: i32 = 82;
pub const INDEX_EXPORTS: i32 = 83;
pub const INVALID_PATH: i32 = 74;
pub const MISSING_PATH: i32 = 75;
pub const MALFORMED_ARCHIVE: i32 = 76;
pub const OUTPUT_LIMIT: i32 = 77;

pub(crate) fn run(
    service: &Service,
    bounds: CheckLibraryCaps,
    content: &[u8],
    path: &[u8],
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<worker::Reply, Refusal> {
    let operation_limit = match path.first() {
        Some(0) => content.len() as u64,
        Some(1) => 16 << 20,
        Some(2 | 3) => 256 << 10,
        _ => return Err(Refusal::Internal("unknown archive operation".into())),
    };
    let limit = limit.min(operation_limit).min(bounds.output_bytes);
    worker::run(
        service,
        WORKER_ARG,
        Caps {
            input_bytes: bounds.max_raw_content_bytes,
            output_bytes: limit,
            cpu_seconds: bounds.cpu_seconds,
            memory_bytes: bounds.memory_bytes,
            wall_ms: bounds.wall_ms,
            diagnostics_bytes: bounds.diagnostics_bytes,
        },
        bounds.diagnostics_bytes,
        cancelled,
        false,
        |writer| {
            writer.write_all(&bounds.max_raw_content_bytes.to_le_bytes())?;
            writer.write_all(&limit.to_le_bytes())?;
            writer.write_all(&(path.len() as u64).to_le_bytes())?;
            writer.write_all(&(content.len() as u64).to_le_bytes())?;
            writer.write_all(path)?;
            writer.write_all(content)
        },
    )
}

/// Read the single bounded worker request. These frames are transport only.
/// The core driver validates the path and decodes the archive.
pub fn read_request(mut input: impl Read) -> io::Result<(Vec<u8>, Vec<u8>, u64)> {
    fn word(input: &mut impl Read) -> io::Result<u64> {
        let mut bytes = [0; 8];
        input.read_exact(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    let content_limit = word(&mut input)?;
    let limit = word(&mut input)?;
    let path_len = word(&mut input)?;
    let content_len = word(&mut input)?;
    if path_len > MAX_REQUEST as u64 || content_len > content_limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized source request",
        ));
    }
    let mut path = vec![0; path_len as usize];
    input.read_exact(&mut path)?;
    let mut content = vec![0; content_len as usize];
    input.read_exact(&mut content)?;
    if input.read(&mut [0])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing source request data",
        ));
    }
    Ok((content, path, limit))
}

pub(crate) fn answer(reply: worker::Reply) -> Result<(u64, Vec<u8>), Refusal> {
    let tag = match reply.status.code() {
        Some(0) => 0,
        Some(INVALID_PATH) => 1,
        Some(MISSING_PATH) => 2,
        Some(MALFORMED_ARCHIVE) => 11,
        Some(code @ INDEX_FILES..=INDEX_EXPORTS) => 12 + (code - INDEX_FILES) as u64,
        Some(OUTPUT_LIMIT) => return Err(Refusal::Limit(Limit::Output)),
        _ => {
            return Err(Refusal::Internal(format!(
                "the source worker ended with {}: {}",
                reply.status,
                String::from_utf8_lossy(&reply.diagnostics)
            )));
        }
    };
    Ok((tag, reply.bytes))
}
