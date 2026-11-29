use super::{Failure, METADATA_LIMIT, decimal, hex};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_pkg::registry_verify::valid_subject;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) struct Authorizer {
    pub(super) subject: Value,
    proof: Provider,
}

enum Provider {
    Key(Ed25519KeyPair),
    Workload(PathBuf),
}

pub(super) struct Intent<'a> {
    pub(super) origin: &'a str,
    pub(super) action: &'a str,
    pub(super) scope: &'a str,
    pub(super) generation: u64,
    pub(super) root: Option<&'a str>,
    pub(super) body: Value,
}

pub(super) fn intent_digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

impl Authorizer {
    pub(super) fn load(
        key: Option<String>,
        workload: Option<String>,
        token_command: Option<String>,
    ) -> Result<Self, Failure> {
        match (key, workload, token_command) {
            (Some(key), None, None) => {
                let pkcs8 = read_file(Path::new(&key), 4096)?;
                let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&pkcs8)
                    .map_err(|_| "invalid PKCS#8 Ed25519 signing key")?;
                Ok(Self {
                    subject: json!(["ed25519", BASE64.encode(key.public_key().as_ref())]),
                    proof: Provider::Key(key),
                })
            }
            (None, Some(workload), Some(command)) => {
                let subject: Value = read_json(&workload)?;
                if !valid_subject(&subject) || subject[0] != "oidc" {
                    return Err("invalid OIDC workload subject".into());
                }
                let command = Path::new(&command).canonicalize()?;
                let meta = command.metadata()?;
                if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                    return Err("the OIDC token command must be an executable file".into());
                }
                Ok(Self {
                    subject,
                    proof: Provider::Workload(command),
                })
            }
            _ => Err(
                "give --key FILE (also --signing-key) or both --workload FILE and --token-command FILE"
                    .into(),
            ),
        }
    }

    pub(super) fn metadata(
        &self,
        intent: Intent<'_>,
        frame_roots: Vec<String>,
        children: Vec<Value>,
    ) -> Result<Value, Failure> {
        let value = json!([
            "hirsel-intent-v1",
            intent.origin,
            intent.action,
            intent.scope,
            intent.generation.to_string(),
            intent.root,
            intent.body,
        ]);
        let bytes = serde_json::to_vec(&value)?;
        let proof = match &self.proof {
            Provider::Key(key) => BASE64.encode(key.sign(&bytes).as_ref()),
            Provider::Workload(command) => {
                let audience = format!(
                    "{}/intent/{}/{}/{}",
                    intent.origin,
                    intent.action,
                    intent.root.unwrap_or("-"),
                    intent_digest(&bytes)
                );
                workload_token(command, &audience)?
            }
        };
        Ok(json!([value, self.subject, proof, frame_roots, children]))
    }
}

fn workload_token(command: &Path, audience: &str) -> Result<String, Failure> {
    let failure = || "OIDC token command failed to supply a compact JWS";
    let mut child = Command::new(command)
        .arg(audience)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failure())?;
    let mut token = String::new();
    // Closing stdout before wait bounds the read even if the provider overproduces.
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(METADATA_LIMIT as u64 + 1)
        .read_to_string(&mut token);
    let status = child.wait().map_err(|_| failure())?;
    let compact = token.trim_end_matches(['\r', '\n']);
    if read.is_err()
        || !status.success()
        || token.len() > METADATA_LIMIT
        || compact.split('.').count() != 3
        || !compact.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    {
        return Err(failure().into());
    }
    token.truncate(compact.len());
    Ok(token)
}

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(format!("{} must be a regular file", path.display()).into());
    }
    let mut bytes = Vec::new();
    (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(format!("{} exceeds {limit} bytes", path.display()).into());
    }
    Ok(bytes)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, Failure> {
    serde_json::from_slice(&read_file(Path::new(path), METADATA_LIMIT)?)
        .map_err(|error| format!("{path}: {error}").into())
}

pub(super) fn enrollment(path: &str, subject: &Value) -> Result<Vec<Value>, Failure> {
    let subjects: Vec<Value> = read_json(path)?;
    validate_subjects(&subjects)?;
    if !subjects.contains(subject) {
        return Err("the initial subject set must contain the active publisher".into());
    }
    Ok(subjects)
}

pub(super) fn rebind_subjects(path: &str) -> Result<Vec<Value>, Failure> {
    let bytes = read_file(Path::new(path), METADATA_LIMIT)?;
    let subjects: Vec<Value> =
        serde_json::from_slice(&bytes).map_err(|error| format!("{path}: {error}"))?;
    validate_subjects(&subjects)?;
    if serde_json::to_vec(&subjects)? != bytes {
        return Err(format!("{path}: --subjects requires canonical JSON bytes").into());
    }
    Ok(subjects)
}

fn validate_subjects(subjects: &[Value]) -> Result<(), Failure> {
    if subjects.is_empty() || !subjects.iter().all(valid_subject) {
        return Err("the subject set must be nonempty and contain only valid subjects".into());
    }
    let ordered = subjects
        .iter()
        .map(serde_json::to_vec)
        .collect::<Result<Vec<_>, _>>()?;
    if !ordered.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err("the subject set must be distinct and in canonical byte order".into());
    }
    Ok(())
}

pub(super) fn generation_pin(text: Option<&str>, enrollment: bool) -> Result<Option<u64>, Failure> {
    match (text, enrollment) {
        (None, _) => Ok(None),
        (Some(text), false) => decimal(text)
            .filter(|value| *value > 0)
            .map(Some)
            .ok_or_else(|| "--generation requires a positive decimal generation".into()),
        (Some(_), true) => Err("--enroll starts at generation zero; omit --generation".into()),
    }
}

pub(super) fn check_generation_pin(
    pin: Option<u64>,
    generation: u64,
    scope: &str,
) -> Result<u64, Failure> {
    if let Some(pin) = pin
        && pin != generation
    {
        return Err(format!(
            "--generation {pin} does not match the verified current generation {generation} for {scope}"
        )
        .into());
    }
    Ok(generation)
}
