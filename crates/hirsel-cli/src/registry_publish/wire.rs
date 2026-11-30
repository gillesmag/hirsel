use super::{Failure, METADATA_LIMIT, decimal, hex, now};
use hirsel_config_schema::registry::{DEFAULT_UPLOAD_FRAME_BYTES, DEFAULT_UPLOAD_TOTAL_BYTES};
use hirsel_pkg::package_content::{CONTENT_LIMIT, Id, Root};
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg::package_store::PackageStore;
use hirsel_pkg::registry_fetch::Client;
use hirsel_pkg::registry_verify::notes::Checkpoint;
use hirsel_pkg::registry_verify::{Release, ReleaseClaim};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, Write};
use std::slice;
use zstd_safe::{CCtx, get_error_name};

const REPLY_LIMIT: usize = 4096;

pub(super) struct Frames {
    file: File,
    offsets: BTreeMap<Root, (u64, usize)>,
    encoder: CCtx<'static>,
    compressed: Vec<u8>,
}

impl Frames {
    pub(super) fn new() -> Result<Self, Failure> {
        Ok(Self {
            file: tempfile::tempfile()?,
            offsets: BTreeMap::new(),
            encoder: hirsel_pkg::package_content::frame_encoder()?,
            compressed: Vec::new(),
        })
    }

    pub(super) fn stage(&mut self, root: Root, bytes: &[u8]) -> Result<(), Failure> {
        if self.offsets.contains_key(&root) {
            return Ok(());
        }
        if bytes.len() > CONTENT_LIMIT {
            return Err(format!("{root}: package expands past 64 MiB").into());
        }
        self.compressed.clear();
        self.compressed
            .reserve(zstd_safe::compress_bound(bytes.len()));
        self.encoder
            .compress2(&mut self.compressed, bytes)
            .map_err(get_error_name)?;
        let len = self.compressed.len();
        if len as u64 > DEFAULT_UPLOAD_FRAME_BYTES {
            return Err(format!(
                "{root}: compressed frame is {len} bytes, limit {DEFAULT_UPLOAD_FRAME_BYTES} bytes"
            )
            .into());
        }
        let at = self.file.stream_position()?;
        self.file.write_all(&(len as u32).to_be_bytes())?;
        self.file.write_all(&self.compressed)?;
        self.offsets.insert(root, (at, len));
        Ok(())
    }

    pub(super) fn finish_staging(&mut self) {
        self.compressed = Vec::new();
    }

    pub(super) fn check_total(&self, roots: &[Root]) -> Result<(), Failure> {
        let size: u64 = roots.iter().map(|root| self.offsets[root].1 as u64).sum();
        if size > DEFAULT_UPLOAD_TOTAL_BYTES {
            return Err(format!(
                "compressed submission is {size} bytes, limit {DEFAULT_UPLOAD_TOTAL_BYTES} bytes"
            )
            .into());
        }
        Ok(())
    }
}

struct Body<'a> {
    metadata: Cursor<Vec<u8>>,
    frames: Option<(slice::Iter<'a, Root>, &'a mut Frames)>,
    remaining: usize,
}

impl Read for Body<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let n = self.metadata.read(output)?;
        if n > 0 || output.is_empty() {
            return Ok(n);
        }
        let Some((roots, frames)) = &mut self.frames else {
            return Ok(0);
        };
        if self.remaining == 0 {
            let Some(root) = roots.next() else {
                return Ok(0);
            };
            let (offset, len) = frames.offsets[root];
            frames.file.seek(io::SeekFrom::Start(offset))?;
            self.remaining = len + 4;
        }
        let n = self.remaining.min(output.len());
        frames.file.read_exact(&mut output[..n])?;
        self.remaining -= n;
        Ok(n)
    }
}

pub(super) struct Receipt {
    checkpoint_origin: String,
    pub(super) index: u64,
    pub(super) head_size: u64,
    root: Option<String>,
}

pub(super) fn submit(
    store: &PackageStore,
    client: &Client<'_>,
    root: Option<Root>,
    metadata: &Value,
    frames: Option<(&[Root], &mut Frames)>,
) -> Result<Receipt, Failure> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, metadata)?;
    let length = bytes.len() - 4;
    if length > METADATA_LIMIT {
        return Err(
            format!("submission metadata is {length} bytes, limit {METADATA_LIMIT} bytes").into(),
        );
    }
    bytes[..4].copy_from_slice(&(length as u32).to_be_bytes());
    let size = bytes.len() as u64
        + frames.as_ref().map_or(0, |(roots, frames)| {
            roots
                .iter()
                .map(|root| frames.offsets[root].1 as u64 + 4)
                .sum()
        });
    let mut body = Body {
        metadata: Cursor::new(bytes),
        frames: frames.map(|(roots, frames)| (roots.iter(), frames)),
        remaining: 0,
    };
    let agent = store
        .transport
        .agent()
        .ok_or("registry publication needs network access")?;
    let origin = client.route().origin();
    let response = agent
        .post(format!("{origin}/v1/submit"))
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .config()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .send(ureq::SendBody::from_reader(&mut body))
        .map_err(|_| format!("{origin}: submit transport failed; the commit may be uncertain"))?;
    let status = response.status().as_u16();
    let mut reply = Vec::new();
    response
        .into_body()
        .as_reader()
        .take(REPLY_LIMIT as u64 + 1)
        .read_to_end(&mut reply)
        .map_err(|_| format!("{origin}: could not read submit reply (HTTP {status})"))?;
    if reply.len() > REPLY_LIMIT {
        return Err(format!("{origin}: oversized submit reply (HTTP {status})").into());
    }
    if status != 200 {
        if status == 413 {
            if let Ok((tag, setting, limit)) =
                serde_json::from_slice::<(String, String, String)>(&reply)
                && tag == "too-large"
                && matches!(
                    setting.as_str(),
                    "host.registry.upload.total_bytes"
                        | "host.registry.upload.frame_bytes"
                        | "host.registry.max_body"
                )
                && let Some(limit) = decimal(&limit)
            {
                return Err(format!(
                    "{origin}: submission is {size} bytes, {setting} limit {limit} bytes (HTTP 413)"
                )
                .into());
            }
            if reply.is_empty() || reply == br#"["too-large"]"# {
                return Err(format!("{origin}: submission is {size} bytes, server refused its size without specifying a limit (HTTP 413)").into());
            }
            for reason in ["limit.cpu", "limit.memory", "limit.output"] {
                if reply == format!("[{reason:?}]").as_bytes() {
                    return Err(format!("{origin}: {reason} (HTTP 413)").into());
                }
            }
        }
        let reason = match status {
            403 => "unauthorized",
            409 => "conflict",
            413 => return Err(format!("{origin}: invalid submit refusal (HTTP 413)").into()),
            422 => "invalid-input",
            503 => "unavailable",
            _ => return Err(format!("{origin}: unexpected submit HTTP {status}").into()),
        };
        if reply != format!("[{reason:?}]").as_bytes() {
            return Err(format!("{origin}: invalid submit refusal (HTTP {status})").into());
        }
        return Err(format!("{origin}: {reason} (HTTP {status})").into());
    }
    let bad = || format!("{origin}: invalid registry submission receipt");
    let row: (String, String, String, Option<String>) =
        serde_json::from_slice(&reply).map_err(|_| bad())?;
    if serde_json::to_vec(&row)? != reply || row.3 != root.map(|root| hex(&root.0)) {
        return Err(bad().into());
    }
    let (checkpoint_origin, index, head_size, root) = row;
    let index = decimal(&index).ok_or_else(bad)?;
    let head_size = decimal(&head_size)
        .filter(|size| *size > index)
        .ok_or_else(bad)?;
    Ok(Receipt {
        checkpoint_origin,
        index,
        head_size,
        root,
    })
}

impl Receipt {
    pub(super) fn covering_head(&self, client: &Client<'_>) -> Result<Checkpoint, Failure> {
        let origin = client.route().origin().to_string();
        let authority = origin.strip_prefix("https://").expect("HTTPS route");
        if self.checkpoint_origin != format!("{authority}/log") {
            return Err(format!("{origin}: receipt names the wrong checkpoint origin").into());
        }
        let head = now()
            .and_then(|time| client.release_checkpoint(time))
            .map_err(|error| -> Failure { error })?;
        if head.size() < self.head_size {
            return Err(
                format!("{origin}: registry has not exposed the receipt's covering head").into(),
            );
        }
        Ok(head)
    }

    pub(super) fn verify(
        &self,
        client: &Client<'_>,
        id: &Id,
        version: &Version,
        root: Root,
    ) -> Result<Release, Failure> {
        let head = self.covering_head(client)?;
        let release = client
            .release(
                &head,
                self.index,
                ReleaseClaim {
                    identity: &id.to_string(),
                    version: &version.to_string(),
                    root,
                    facts: None,
                },
            )
            .map_err(|error| -> Failure { error })?;
        Ok(release)
    }

    pub(super) fn json(&self) -> Value {
        json!([
            self.checkpoint_origin,
            self.index.to_string(),
            self.head_size.to_string(),
            self.root,
        ])
    }
}
