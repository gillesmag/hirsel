//! Build provenance for one host archive, checked before extraction.
use crate::{Code, Failure, ReleaseSource, Result, host::tagged_provenance, selection::Release};
use serde::Deserialize;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const REPOSITORY: &str = "hirsel-lang/hirsel";
const LIMIT: u64 = 8 * 1024 * 1024;

pub trait Provenance {
    /// `archive` is the manager's private copy and has the signed digest.
    /// A refusal leaves nothing extracted.
    fn verify(&self, archive: &Path, release: &Release, token: Option<&str>) -> Result<()>;
}

fn refused(release: &Release, reason: impl std::fmt::Display) -> Failure {
    Failure {
        field: Some("verify"),
        ..Failure::integrity(format!(
            "{} has no accepted build attestation: {reason}",
            release.tag.asset(&release.host)
        ))
    }
}

/// GitHub serves the Sigstore bundles for a subject digest. The GitHub CLI
/// verifies them against the workflow, ref and commit this release names,
/// with the same policy the release signer applied before it signed.
impl Provenance for ReleaseSource {
    fn verify(&self, archive: &Path, release: &Release, token: Option<&str>) -> Result<()> {
        let tag = release.tag.canonical();
        let pre = release.tag.version().pre.as_str();
        let (workflow, source) = if pre.starts_with("canary.") {
            return Err(refused(release, "canary releases carry none"));
        } else if pre.starts_with("nightly.") {
            ("nightly.yml", "refs/heads/main".to_owned())
        } else {
            let workflow = tagged_provenance(&release.tag)
                .ok_or_else(|| refused(release, "the release host supplies the signature"))?;
            (workflow, format!("refs/tags/{tag}"))
        };
        let url = format!(
            "https://api.github.com/repos/{REPOSITORY}/attestations/sha256:{}",
            release.archive
        );
        let (body, length) = match self.request(&url, "build attestation", token) {
            Err(e) if e.code == Code::ReleaseMissing => {
                return Err(refused(release, "GitHub lists none for its digest"));
            }
            other => other?,
        };
        #[derive(Deserialize)]
        struct Page {
            attestations: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            bundle: Option<serde_json::Value>,
            bundle_url: Option<String>,
        }
        let unreadable = || refused(release, "GitHub returned an unreadable attestation");
        let bytes = crate::transport::metadata(body, length, LIMIT, "build attestation")?;
        let page: Page = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
        let mut bundles = tempfile::NamedTempFile::with_suffix(".jsonl")
            .map_err(|e| Failure::filesystem("create attestation scratch", e))?;
        let mut count = 0;
        for entry in page.attestations.into_iter().take(16) {
            // The list names a Snappy block per bundle on a storage host. The
            // credential stays with the list request.
            let bundle = match (entry.bundle, entry.bundle_url) {
                (Some(inline), _) if !inline.is_null() => inline,
                (_, Some(url)) => {
                    let (body, length) = self.get(&url, "build attestation bundle")?;
                    let packed =
                        crate::transport::metadata(body, length, LIMIT, "build attestation")?;
                    unsnap(&packed, LIMIT as usize)
                        .and_then(|json| serde_json::from_slice(&json).ok())
                        .ok_or_else(unreadable)?
                }
                _ => continue,
            };
            writeln!(bundles, "{bundle}")
                .map_err(|e| Failure::filesystem("write attestation scratch", e))?;
            count += 1;
        }
        if count == 0 {
            return Err(refused(release, "GitHub lists none for its digest"));
        }
        bundles
            .flush()
            .map_err(|e| Failure::filesystem("write attestation scratch", e))?;
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed system tool, run in the caller's own session"
        )]
        let mut command = Command::new("gh");
        command
            .args(["attestation", "verify"])
            .arg(archive)
            .arg("--bundle")
            .arg(bundles.path())
            .args(["--hostname", "github.com", "--repo", REPOSITORY])
            .arg("--signer-workflow")
            .arg(format!("{REPOSITORY}/.github/workflows/{workflow}"))
            .args(["--source-ref", &source])
            .args(["--source-digest", &release.commit])
            .env_clear()
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for name in ["PATH", "HOME", "SSL_CERT_FILE", "SSL_CERT_DIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let output = command.output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Failure::input(
                    "verify",
                    "signature+attestation requires the GitHub CLI (gh) on PATH",
                )
            } else {
                Failure::filesystem("run gh attestation verify", e)
            }
        })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.lines().rfind(|line| !line.trim().is_empty());
        Err(refused(release, reason.unwrap_or("gh refused it").trim()))
    }
}

/// One Snappy block: a varint length, then literal and copy elements.
fn unsnap(input: &[u8], limit: usize) -> Option<Vec<u8>> {
    let (mut at, mut length, mut shift) = (0, 0usize, 0);
    loop {
        let byte = *input.get(at)?;
        at += 1;
        length |= usize::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
    if length > limit {
        return None;
    }
    let mut out = Vec::with_capacity(length);
    while at < input.len() {
        let tag = input[at];
        at += 1;
        let short = usize::from(tag >> 2);
        let (count, offset) = match tag & 3 {
            0 => {
                let mut count = short;
                if count >= 60 {
                    let width = count - 59;
                    let bytes = input.get(at..at + width)?;
                    count = bytes.iter().rev().fold(0, |n, b| n << 8 | usize::from(*b));
                    at += width;
                }
                let literal = input.get(at..at.checked_add(count + 1)?)?;
                if literal.len() > length - out.len() {
                    return None;
                }
                out.extend_from_slice(literal);
                at += literal.len();
                continue;
            }
            1 => {
                let low = usize::from(*input.get(at)?);
                at += 1;
                ((short & 7) + 4, usize::from(tag >> 5) << 8 | low)
            }
            width => {
                let width = if width == 2 { 2 } else { 4 };
                let bytes = input.get(at..at + width)?;
                at += width;
                let offset = bytes.iter().rev().fold(0, |n, b| n << 8 | usize::from(*b));
                (short + 1, offset)
            }
        };
        if offset == 0 || offset > out.len() || count > length - out.len() {
            return None;
        }
        for _ in 0..count {
            out.push(out[out.len() - offset]);
        }
    }
    (out.len() == length).then_some(out)
}

#[cfg(test)]
mod tests {
    /// A wrong copy offset or length rule refuses every attested release,
    /// and no fixture reaches this decoder. The block is encoded by hand from
    /// the format description: literal "abc", a one-byte-offset copy of 4 at
    /// offset 3, a two-byte-offset copy of 4 at offset 7.
    #[test]
    fn snappy_block_elements() {
        let block = [11, 0x08, b'a', b'b', b'c', 0x01, 3, 0x0e, 7, 0];
        assert_eq!(
            super::unsnap(&block, 64).as_deref(),
            Some(&b"abcabcaabca"[..])
        );
        assert_eq!(super::unsnap(&block, 10), None);
        assert_eq!(
            super::unsnap(&[4, 0x08, b'a', b'b', b'c', 0x01, 4], 64),
            None
        );
    }
}
