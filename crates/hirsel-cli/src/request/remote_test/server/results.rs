use super::{Reply, hex};
use crate::request::remote_test::{ARTIFACT_BYTES, PAGE_BYTES, Page, ROWS, Row, Terminal};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_files::{open_directory, walk};
use std::fs::File;
use std::path::Path;

fn bytes(spool: &File, name: &str, limit: usize) -> Result<Vec<u8>, u16> {
    walk(spool, Path::new(name))
        .and_then(|entry| entry.read_vec(limit))
        .map(|(data, _)| data)
        .map_err(|_| 503)
}

pub(super) fn read(resource: &str) -> Reply {
    let spool = open_directory(Path::new("/run/hirselwork/attempt")).map_err(|_| 503u16)?;
    if let Some(digest) = resource.strip_prefix("artifacts/") {
        if !hex(digest, 64) {
            return Err(404);
        }
        let tape = bytes(&spool, &format!("artifacts/{digest}.tape"), ARTIFACT_BYTES)?;
        if ContentHash::of_bytes(&tape).to_string() != digest {
            return Err(503);
        }
        return Ok((200, tape));
    }
    let cursor = resource
        .strip_prefix("results?after=")
        .ok_or(404u16)?
        .parse::<usize>()
        .map_err(|_| 400u16)?;
    let terminal = bytes(&spool, "terminal.json", PAGE_BYTES / 2 + 1024)?;
    let mut budget = PAGE_BYTES - 64;
    let terminal: Terminal = serde_json::from_slice(&terminal).map_err(|_| 503u16)?;
    if terminal.rows > ROWS {
        return Err(503);
    }
    if cursor > terminal.rows {
        return Err(400);
    }
    let mut rows = Vec::new();
    for seq in cursor..terminal.rows {
        let raw = bytes(&spool, &format!("rows/{seq}.json"), PAGE_BYTES / 2)?;
        if raw.len() + 1 > budget {
            break;
        }
        budget -= raw.len() + 1;
        let row: Row = serde_json::from_slice(&raw).map_err(|_| 503u16)?;
        if row.sequence != seq {
            return Err(503);
        }
        rows.push(row);
    }
    let complete = cursor + rows.len() == terminal.rows;
    let mut page = Page {
        rows,
        terminal: complete.then_some(terminal),
    };
    let mut out = serde_json::to_vec(&page).map_err(|_| 503u16)?;
    if out.len() > PAGE_BYTES && !page.rows.is_empty() {
        page.terminal = None;
        out = serde_json::to_vec(&page).map_err(|_| 503u16)?;
    }
    if out.len() > PAGE_BYTES {
        return Err(503);
    }
    Ok((200, out))
}
