use super::contract::{self, Refusal, Result as AgentResult};
use super::{
    Failure, METADATA_LIMIT, decimal, hex, now, plan::ChildRelease, preflight::ReceivingLog, trust,
};
use hirsel_config_schema::registry::{DEFAULT_UPLOAD_FRAME_BYTES, DEFAULT_UPLOAD_TOTAL_BYTES};
use hirsel_envelope::RefusalCode;
use hirsel_pkg::package_content::{CONTENT_LIMIT, Id, Root};
use hirsel_pkg::package_docs::PackageDocs;
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::Client;
use hirsel_pkg_registry::registry_verify::notes::{Checkpoint, Log};
use hirsel_pkg_registry::registry_verify::{Release, ReleaseClaim};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, Write};
use std::slice;

const REPLY_LIMIT: usize = 4096;
const REFUSAL_DETAIL_LIMIT: usize = 512;

pub(super) struct Frames {
    file: File,
    offsets: BTreeMap<Root, (u64, usize)>,
    encoder: hirsel_zstd::Encoder,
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
        self.encoder.encode_into(&mut self.compressed, bytes)?;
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
    roots: slice::Iter<'a, Root>,
    frames: &'a mut Frames,
    remaining: usize,
}

impl Read for Body<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let n = self.metadata.read(output)?;
        if n > 0 || output.is_empty() {
            return Ok(n);
        }
        if self.remaining == 0 {
            let Some(root) = self.roots.next() else {
                return Ok(0);
            };
            let (offset, len) = self.frames.offsets[root];
            self.frames.file.seek(io::SeekFrom::Start(offset))?;
            self.remaining = len + 4;
        }
        let n = self.remaining.min(output.len());
        self.frames.file.read_exact(&mut output[..n])?;
        self.remaining -= n;
        Ok(n)
    }
}

/// Live workspace jobs can supply a locator only after their signed release is read back
/// under the receiving log's trust. Dry runs never populate this table.
#[derive(Default)]
pub(super) struct ConfirmedChildren(BTreeMap<(ReceivingLog, Root), Release>);

impl ConfirmedChildren {
    pub(super) fn record(&mut self, client: &Client<'_>, release: Release) {
        self.0
            .insert((ReceivingLog::of(client), release.root()), release);
    }

    pub(super) fn hints(
        &self,
        client: &Client<'_>,
        children: &BTreeMap<Root, ChildRelease>,
    ) -> AgentResult<Vec<Value>> {
        let receiving = ReceivingLog::of(client);
        children
            .iter()
            .map(|(&root, child)| {
                let release = match child {
                    ChildRelease::Verified(release) => release,
                    ChildRelease::Planned => {
                        self.0.get(&(receiving.clone(), root)).ok_or_else(|| {
                            Refusal::internal(format!("{root}: child release was not confirmed"))
                        })?
                    }
                };
                Ok(json!([
                    release.id().to_string(),
                    release.version().to_string(),
                    hex(&release.root().0),
                    release.index().to_string(),
                ]))
            })
            .collect()
    }
}

pub(super) struct Receipt {
    checkpoint_origin: String,
    pub(super) index: u64,
    pub(super) head_size: u64,
}

pub(super) fn submit(
    store: &PackageSources,
    client: &Client<'_>,
    root: Root,
    metadata: &Value,
    (roots, frames): (&[Root], &mut Frames),
    docs: Option<&PackageDocs>,
    proof: &str,
) -> AgentResult<Receipt> {
    let bytes = metadata_frame(metadata)?;
    // G-51: the docs payload whose digest the intent signs follows the frames as one
    // four-byte big-endian length and the payload, at most 64 KiB.
    let trailer = docs.map_or_else(Vec::new, |docs| {
        let payload = docs.payload();
        let mut trailer = Vec::with_capacity(4 + payload.len());
        trailer.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        trailer.extend_from_slice(payload);
        trailer
    });
    let size = bytes.len() as u64
        + roots
            .iter()
            .map(|root| frames.offsets[root].1 as u64 + 4)
            .sum::<u64>()
        + trailer.len() as u64;
    let body = Body {
        metadata: Cursor::new(bytes),
        roots: roots.iter(),
        frames,
        remaining: 0,
    }
    .chain(Cursor::new(trailer));
    send(store, client, Some(root), body, size, proof)
}

/// Registry administration has no package frames. Only advise carries a second frame.
pub(super) fn submit_operation(
    store: &PackageSources,
    client: &Client<'_>,
    root: Option<Root>,
    metadata: &Value,
    osv: Option<&[u8]>,
    proof: &str,
) -> AgentResult<Receipt> {
    let mut frame = metadata_frame(metadata)?;
    if let Some(osv) = osv {
        if osv.len() > METADATA_LIMIT {
            return Err(Refusal::refused(
                RefusalCode::RegistryTooLarge,
                "the OSV document exceeds one MiB",
            ));
        }
        frame.extend_from_slice(&(osv.len() as u32).to_be_bytes());
        frame.extend_from_slice(osv);
    }
    let size = frame.len() as u64;
    send(store, client, root, Cursor::new(frame), size, proof)
}

fn metadata_frame(metadata: &Value) -> AgentResult<Vec<u8>> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, metadata).map_err(Refusal::internal)?;
    let length = bytes.len() - 4;
    if length > METADATA_LIMIT {
        return Err(Refusal::refused(
            RefusalCode::RegistryTooLarge,
            format!("submission metadata is {length} bytes, limit {METADATA_LIMIT} bytes"),
        ));
    }
    bytes[..4].copy_from_slice(&(length as u32).to_be_bytes());
    Ok(bytes)
}

fn send(
    store: &PackageSources,
    client: &Client<'_>,
    root: Option<Root>,
    mut body: impl Read,
    size: u64,
    proof: &str,
) -> AgentResult<Receipt> {
    let agent = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("registry publication needs network access"))?;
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
        .map_err(|_| {
            Refusal::retry(
                RefusalCode::RegistryBusy,
                format!("{origin}: submit transport failed; the commit may be uncertain"),
                1,
            )
        })?;
    let status = response.status().as_u16();
    let retry_after = contract::retry_after(
        response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
    );
    let mut reply = Vec::new();
    response
        .into_body()
        .as_reader()
        .take(REPLY_LIMIT as u64 + 1)
        .read_to_end(&mut reply)
        .map_err(|_| {
            Refusal::retry(
                RefusalCode::RegistryBusy,
                format!("{origin}: could not read submit reply (HTTP {status})"),
                retry_after,
            )
        })?;
    // A front layer's 413 page can exceed the writer's reply bound; only its head is quoted.
    if status == 413 {
        return Err(Refusal::refused(
            RefusalCode::RegistryTooLarge,
            size_refusal(&origin, size, &reply, proof),
        ));
    }
    if reply.len() > REPLY_LIMIT {
        return Err(trust(format!(
            "{origin}: oversized submit reply (HTTP {status})"
        )));
    }
    if status != 200 {
        return Err(submit_refusal(&origin, status, &reply, retry_after, proof));
    }
    let bad = || trust(format!("{origin}: invalid registry submission receipt"));
    let row: (String, String, String, Option<String>) =
        serde_json::from_slice(&reply).map_err(|_| bad())?;
    if serde_json::to_vec(&row).map_err(Refusal::internal)? != reply
        || row.3 != root.map(|root| hex(&root.0))
    {
        return Err(bad());
    }
    let (checkpoint_origin, index, head_size, _) = row;
    let index = decimal(&index).ok_or_else(bad)?;
    let head_size = decimal(&head_size)
        .filter(|size| *size > index)
        .ok_or_else(bad)?;
    Ok(Receipt {
        checkpoint_origin,
        index,
        head_size,
    })
}

/// Registry §3: a 403, 409 or 422 body is `[code,message]` with one of the codes listed for its
/// status, a 422 may instead be `["min-hirsel",required,registry_version]`, and 500 and 503 are
/// `["internal"]` and one of `["unavailable"]`, `["busy"]`, or `["rate-limited"]`.
fn submit_refusal(
    origin: &dyn std::fmt::Display,
    status: u16,
    reply: &[u8],
    retry_after: u64,
    proof: &str,
) -> Refusal {
    let codes: &[(&str, RefusalCode)] = match status {
        403 => &[
            ("authority", RefusalCode::RegistryAuthority),
            ("role", RefusalCode::RegistryRole),
            ("token-reused", RefusalCode::RegistryTokenReused),
            ("enrollment-refused", RefusalCode::RegistryEnrollmentRefused),
            ("denied", RefusalCode::RegistryDenied),
        ],
        409 => &[
            ("label-conflict", RefusalCode::RegistryLabelConflict),
            ("stale-generation", RefusalCode::RegistryStaleGeneration),
            ("predecessor", RefusalCode::RegistryPredecessor),
        ],
        422 => return invalid_refusal(origin, reply, proof),
        500 => return Refusal::internal(format!("{origin}: registry submit failed (HTTP 500)")),
        503 => {
            let (code, message) = match reply {
                br#"["rate-limited"]"# => (RefusalCode::RegistryRateLimited, "registry rate limit"),
                br#"["busy"]"# => (RefusalCode::RegistryBusy, "registry busy"),
                _ => (RefusalCode::RegistryBusy, "registry unavailable"),
            };
            return Refusal::retry(
                code,
                format!("{origin}: {message} (HTTP 503); the commit may be uncertain"),
                retry_after,
            );
        }
        429 => {
            if let Ok((tag, budget, limit)) =
                serde_json::from_slice::<(String, String, String)>(reply)
                && tag == "quota"
                && matches!(
                    budget.as_str(),
                    "releases"
                        | "bytes-day"
                        | "bytes-total"
                        | "frame"
                        | "scopes-subject"
                        | "scopes-self-certified"
                        | "scopes-external"
                        | "attempts-subject"
                        | "attempts-channel"
                        | "control-scope"
                        | "control-subject"
                )
                && decimal(&limit).is_some()
            {
                let message = format!("{origin}: registry {budget} quota exceeded");
                let refusal = if matches!(budget.as_str(), "attempts-subject" | "attempts-channel")
                {
                    Refusal::retry(RefusalCode::RegistryQuota, message, retry_after)
                } else {
                    Refusal::refused(RefusalCode::RegistryQuota, message)
                };
                return refusal
                    .field("budget", budget.into())
                    .field("limit", limit.into());
            }
            return Refusal::retry(
                RefusalCode::RegistryRateLimited,
                format!("{origin}: registry rate limit"),
                retry_after,
            );
        }
        _ => return trust(format!("{origin}: unexpected submit HTTP {status}")),
    };
    if let Ok((code, message)) = serde_json::from_slice::<(String, String)>(reply)
        && let Some(&(_, known)) = codes.iter().find(|(wire, _)| *wire == code)
    {
        let message = redact(&message, proof);
        return Refusal::refused(known, format!("{origin}: {message} (HTTP {status})"));
    }
    trust(format!("{origin}: invalid submit refusal (HTTP {status})"))
}

fn invalid_refusal(origin: &dyn std::fmt::Display, reply: &[u8], proof: &str) -> Refusal {
    if let Ok((tag, required, running)) = serde_json::from_slice::<(String, String, String)>(reply)
        && tag == "min-hirsel"
        && let (Some(required), Some(running)) = (
            hirsel_core_ids::hirsel_version::Core::parse(&required),
            hirsel_core_ids::hirsel_version::HirselVersion::from_release(Some(&running))
                .filter(|version| version.as_str() == running),
        )
    {
        return Refusal::refused(
            RefusalCode::RegistryMinHirsel,
            format!(
                "{origin}: the package needs Hirsel {required}, the registry runs {running} (HTTP 422)"
            ),
        );
    }
    let codes = [
        ("invalid", RefusalCode::RegistryInvalid),
        ("no-owner", RefusalCode::RegistryNoOwner),
        ("owner-must-be-key", RefusalCode::RegistryOwnerMustBeKey),
        ("check-failed", RefusalCode::RegistryCheckFailed),
    ];
    let known = |code: &str| {
        codes
            .into_iter()
            .find_map(|(wire, known)| (wire == code).then_some(known))
            .unwrap_or(RefusalCode::RegistryInvalid)
    };
    let (code, detail) = match serde_json::from_slice::<Value>(reply) {
        Ok(Value::Array(row)) if row.len() == 2 => (
            known(row[0].as_str().unwrap_or_default()),
            row[1].as_str().and_then(|text| refusal_detail(text, proof)),
        ),
        Ok(Value::Object(fields)) => (
            known(
                fields
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            ["detail", "reason", "message", "error"]
                .into_iter()
                .find_map(|field| {
                    fields
                        .get(field)
                        .and_then(Value::as_str)
                        .and_then(|text| refusal_detail(text, proof))
                }),
        ),
        Ok(Value::String(text)) => (RefusalCode::RegistryInvalid, refusal_detail(&text, proof)),
        Err(_) => (
            RefusalCode::RegistryInvalid,
            std::str::from_utf8(reply).ok().and_then(|text| {
                let text = text.trim_start();
                if text.starts_with(['<', '{', '[', '"']) {
                    return None;
                }
                refusal_detail(text, proof)
            }),
        ),
        _ => (RefusalCode::RegistryInvalid, None),
    };
    let detail = detail
        .as_deref()
        .unwrap_or("the submission is malformed or inconsistent");
    Refusal::refused(code, format!("{origin}: {detail} (HTTP 422)"))
}

fn refusal_detail(text: &str, proof: &str) -> Option<String> {
    let clean: String = redact(text, proof)
        .chars()
        .map(|c| match c {
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => ' ',
            _ if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let mut detail = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if matches!(detail.as_str(), "" | "invalid" | "invalid-input") {
        return None;
    }
    if detail.len() > REFUSAL_DETAIL_LIMIT {
        detail.truncate(detail.floor_char_boundary(REFUSAL_DETAIL_LIMIT - '…'.len_utf8()));
        detail.push('…');
    }
    Some(detail)
}

fn redact(text: &str, proof: &str) -> String {
    if proof.is_empty() {
        text.to_owned()
    } else {
        text.replace(proof, "[redacted]")
    }
}

/// A writer refusal names its limit as `["too-large",key,decimal]`. A 413 from a layer in front
/// of the writer (edge, proxy or HTTP server) carries its own body, which is quoted.
fn size_refusal(origin: &dyn std::fmt::Display, size: u64, reply: &[u8], proof: &str) -> String {
    if let Ok((tag, key, limit)) = serde_json::from_slice::<(String, String, String)>(reply)
        && tag == "too-large"
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_')
        && !key.is_empty()
        && let Some(limit) = decimal(&limit)
    {
        return format!(
            "{origin}: submission is {size} bytes; {key} limit {limit} exceeded (HTTP 413)"
        );
    }
    let redacted = redact(&String::from_utf8_lossy(reply), proof);
    let prefix = &redacted.as_bytes()[..redacted.len().min(200)];
    let head = if proof.len() > prefix.len() && proof.as_bytes().starts_with(prefix) {
        b"[redacted]"
    } else {
        prefix
    };
    format!(
        "{origin}: submission is {size} bytes; refused for size before the registry writer (HTTP 413, body {:?})",
        String::from_utf8_lossy(head)
    )
}

impl Receipt {
    pub(super) fn covering_head(&self, client: &Client<'_>) -> AgentResult<Checkpoint> {
        let time = now().map_err(Refusal::internal)?;
        let head = client
            .after_submit()
            .release_checkpoint(time)
            .map_err(trust)?;
        self.check_head(client, Log::Release, &head)?;
        Ok(head)
    }

    pub(super) fn check_head(
        &self,
        client: &Client<'_>,
        log: Log,
        head: &Checkpoint,
    ) -> AgentResult<()> {
        let origin = client.route().origin();
        if self.checkpoint_origin != format!("{}/{}", origin.authority(), log.prefix()) {
            return Err(trust(format!(
                "{origin}: receipt names the wrong checkpoint origin"
            )));
        }
        if head.size() < self.head_size {
            return Err(Refusal::retry(
                RefusalCode::RegistryBusy,
                format!("{origin}: registry has not exposed the receipt's covering head"),
                1,
            ));
        }
        Ok(())
    }

    pub(super) fn verify(
        &self,
        client: &Client<'_>,
        id: &Id,
        version: &Version,
        root: Root,
    ) -> AgentResult<Release> {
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
            .map_err(trust)?;
        Ok(release)
    }
}

#[cfg(test)]
mod tests {
    use super::submit_refusal;
    use hirsel_envelope::{ExitClass, RefusalCode};
    use serde_json::json;

    #[test]
    fn submit_refusal_decodes_closed_quota_budgets() {
        let origin = "https://pkg.example";
        let budgets = [
            ("releases", false),
            ("bytes-day", false),
            ("bytes-total", false),
            ("frame", false),
            ("scopes-subject", false),
            ("scopes-self-certified", false),
            ("scopes-external", false),
            ("attempts-subject", true),
            ("attempts-channel", true),
            ("control-scope", false),
            ("control-subject", false),
        ];
        for (budget, retryable) in budgets {
            let reply = format!(r#"["quota","{budget}","7"]"#);
            let refusal = submit_refusal(&origin, 429, reply.as_bytes(), 12, "secret");
            assert_eq!(
                refusal.code(),
                RefusalCode::RegistryQuota,
                "budget {budget}"
            );
            let expected_exit = if retryable {
                ExitClass::Transient
            } else {
                ExitClass::Refused
            };
            assert_eq!(refusal.exit_class(), expected_exit, "{budget}: {refusal:?}");
            assert_eq!(
                refusal.retry_after(),
                retryable.then_some(12),
                "{budget}: {refusal:?}"
            );
            assert_eq!(
                refusal.fields().get("budget"),
                Some(&json!(budget)),
                "budget field missing for {budget}: {refusal:?}"
            );
            assert_eq!(
                refusal.fields().get("limit"),
                Some(&json!("7")),
                "limit field missing for {budget}: {refusal:?}"
            );
        }
        let legacy = submit_refusal(
            &origin,
            429,
            br#"["quota","scopes-global","7"]"#,
            5,
            "secret",
        );
        assert_eq!(legacy.code(), RefusalCode::RegistryRateLimited);
    }
}
