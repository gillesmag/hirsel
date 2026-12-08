//! Signer discovery and least-privileged choice (cli.md, Signers).
//!
//! Candidates come in discovery order: an explicit `--key` or `--agent-key` alone; otherwise
//! `HIRSEL_OWNER_KEY`, `HIRSEL_SIGNING_KEY`, a GitHub Actions job and a GitLab token, then the
//! key store's file for the intent's scope, the ssh-agent's Ed25519-family keys and
//! `~/.ssh/id_ed25519`. Each intent is signed by the candidate whose grant permits its action
//! with the least privilege, ties going to discovery order.

pub(super) mod agent;
pub(super) mod ci;
pub(super) mod keys;
pub(super) mod ssh;

use super::contract::Refusal;
use super::{Failure, hex};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_envelope::RefusalCode;
use hirsel_pkg_registry::registry_verify::{Action, Grant, Role};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const KEY_LIMIT: usize = 64 * 1024;

pub(super) struct Intent<'a> {
    pub(super) origin: &'a str,
    pub(super) action: &'a str,
    pub(super) scope: &'a str,
    pub(super) generation: u64,
    pub(super) root: Option<&'a str>,
    pub(super) body: Value,
}

impl Intent<'_> {
    pub(super) fn value(&self) -> Value {
        json!([
            "hirsel-intent-v1",
            self.origin,
            self.action,
            self.scope,
            self.generation.to_string(),
            self.root,
            self.body,
        ])
    }

    /// The PerIntent audience (registry.md §1).
    pub(super) fn audience(&self, bytes: &[u8]) -> String {
        format!(
            "{}/intent/{}/{}/{}",
            self.origin,
            self.action,
            self.root.unwrap_or("-"),
            hex(&Sha256::digest(bytes))
        )
    }
}

enum Signer {
    Key(keys::Key),
    Agent(agent::AgentKey),
    /// The job's identity is learned from its first token.
    GitHub {
        endpoint: ci::GitHub,
        workload: Option<ci::Workload>,
    },
    /// A fixed-audience token, spent on the first intent it signs.
    GitLab {
        token: String,
        workload: ci::Workload,
        spent: Option<Vec<u8>>,
    },
}

struct Candidate {
    source: String,
    signer: Signer,
}

impl Candidate {
    fn key(source: String, key: keys::Key) -> Self {
        Self {
            source,
            signer: Signer::Key(key),
        }
    }

    /// The grants this candidate can sign as for `intent`, whose SHA-256 is `digest`: its
    /// key's own, or each grant naming its job. A fixed-audience token signs only a publish,
    /// and only the one intent it first signed.
    fn grants<'g>(&self, grants: &'g [Grant], action: Action<'_>, digest: &[u8]) -> Vec<&'g Grant> {
        let subject = match &self.signer {
            Signer::Key(key) => key.subject(),
            Signer::Agent(key) => key.subject.clone(),
            Signer::GitHub { workload, .. } => {
                let Some(workload) = workload else {
                    return Vec::new();
                };
                return grants
                    .iter()
                    .filter(|g| workload.matches(&g.subject))
                    .collect();
            }
            Signer::GitLab {
                workload, spent, ..
            } => {
                if !matches!(action, Action::Publish(_))
                    || spent.as_deref().is_some_and(|spent| spent != digest)
                {
                    return Vec::new();
                }
                return grants
                    .iter()
                    .filter(|g| workload.matches(&g.subject))
                    .collect();
            }
        };
        grants.iter().filter(|g| g.subject == subject).collect()
    }

    fn describe(&self) -> String {
        let name = match &self.signer {
            Signer::Key(key) => ssh::fingerprint(&key.subject()),
            Signer::Agent(key) => ssh::fingerprint(&key.subject),
            Signer::GitHub {
                workload: Some(workload),
                ..
            }
            | Signer::GitLab { workload, .. } => ssh::fingerprint(&workload.subject()),
            Signer::GitHub { workload: None, .. } => "a GitHub Actions job".into(),
        };
        format!("{name} ({})", self.source)
    }
}

/// How much a grant lets its holder do, least first: a publisher listing packages, then a
/// publisher for every package, then a publisher with `advise`, then an owner.
pub(super) fn rank(grant: &Grant) -> u8 {
    match &grant.role {
        Role::Publisher { advise: true, .. } => 2,
        Role::Publisher {
            packages: Some(_), ..
        } => 0,
        Role::Publisher { packages: None, .. } => 1,
        Role::Owner => 3,
    }
}

/// Of the candidates' grants, in discovery order, the least-privileged one permitting
/// `action`, with its candidate's index; ties go to the earlier candidate.
pub(super) fn least_privileged<'g>(
    candidates: &[Vec<&'g Grant>],
    action: Action<'_>,
) -> Option<(usize, &'g Grant)> {
    candidates
        .iter()
        .enumerate()
        .flat_map(|(i, grants)| grants.iter().map(move |grant| (i, *grant)))
        .filter(|(_, grant)| grant.permits(action))
        .min_by_key(|(_, grant)| rank(grant))
}

pub(super) struct Signed {
    pub(super) subject: Value,
    pub(super) proof: String,
    /// `KIND SHA256:… (source), role of scope`.
    pub(super) report: String,
}

pub(super) struct Signers {
    explicit: bool,
    environment: Vec<Candidate>,
    store: Option<PathBuf>,
    scoped: BTreeMap<String, Option<Candidate>>,
    local: Vec<Candidate>,
}

impl Signers {
    pub(super) fn discover(
        key: Option<String>,
        agent_key: Option<String>,
    ) -> Result<Self, Failure> {
        let mut signers = Self {
            explicit: true,
            environment: Vec::new(),
            store: None,
            scoped: BTreeMap::new(),
            local: Vec::new(),
        };
        match (key.map(Zeroizing::new), agent_key) {
            (Some(_), Some(_)) => return Err("give --key or --agent-key, not both".into()),
            (Some(path), None) => {
                if path.trim_start().starts_with("-----BEGIN ") {
                    return Err(
                        "--key takes a file path; use HIRSEL_SIGNING_KEY for PEM text".into(),
                    );
                }
                let text = read_file(Path::new(path.as_str()))?;
                let key = keys::parse(&text, &path)?;
                signers
                    .environment
                    .push(Candidate::key(path.to_string(), key));
                return Ok(signers);
            }
            (None, Some(fingerprint)) => {
                let socket = agent_socket().ok_or("--agent-key needs SSH_AUTH_SOCK")?;
                let key = agent::identities(&socket)?
                    .into_iter()
                    .find(|key| {
                        ssh::fingerprint(&key.subject)
                            .split_once(' ')
                            .is_some_and(|(_, print)| print == fingerprint)
                    })
                    .ok_or_else(|| {
                        format!("ssh-agent holds no Ed25519-family key {fingerprint}")
                    })?;
                signers.environment.push(Candidate {
                    source: "ssh-agent".into(),
                    signer: Signer::Agent(key),
                });
                return Ok(signers);
            }
            (None, None) => signers.explicit = false,
        }
        for var in ["HIRSEL_OWNER_KEY", "HIRSEL_SIGNING_KEY"] {
            if let Some(value) = std::env::var_os(var) {
                let value = Zeroizing::new(value.into_encoded_bytes());
                let text = if value.trim_ascii_start().starts_with(b"-----BEGIN ") {
                    value
                } else {
                    read_file(Path::new(OsStr::from_bytes(&value)))
                        .map_err(|_| format!("{var}: cannot read the configured key file"))?
                };
                signers
                    .environment
                    .push(Candidate::key(var.into(), keys::parse(&text, var)?));
            }
        }
        if let Some(endpoint) = ci::GitHub::from_env() {
            signers.environment.push(Candidate {
                source: "GitHub Actions".into(),
                signer: Signer::GitHub {
                    endpoint,
                    workload: None,
                },
            });
        }
        if let Ok(token) = std::env::var("HIRSEL_ID_TOKEN") {
            let token = token.trim().to_owned();
            let workload = ci::gitlab(&ci::claims(&token)?)?;
            signers.environment.push(Candidate {
                source: "HIRSEL_ID_TOKEN".into(),
                signer: Signer::GitLab {
                    token,
                    workload,
                    spent: None,
                },
            });
        }
        signers.store = data_home().map(|data| data.join("hirsel/keys"));
        // An absent or unreachable agent only means it offers no candidate.
        if let Some(socket) = agent_socket()
            && let Ok(keys) = agent::identities(&socket)
        {
            signers.local.extend(keys.into_iter().map(|key| Candidate {
                source: "ssh-agent".into(),
                signer: Signer::Agent(key),
            }));
        }
        // A missing, encrypted or security-key default file signs through the agent, if at all.
        if let Some(home) = absolute("HOME") {
            let path = home.join(".ssh/id_ed25519");
            if let Ok(text) = read_file(&path)
                && let Ok(key) = keys::parse(&text, &path.display().to_string())
            {
                signers
                    .local
                    .push(Candidate::key(path.display().to_string(), key));
            }
        }
        Ok(signers)
    }

    /// Validate local signer availability without signing an intent or sending its
    /// digest to a token endpoint. Staged keys only count without an explicit signer.
    pub(super) fn enrollment_candidates<'a>(
        &mut self,
        intent: &Intent<'_>,
        grants: &'a [Grant],
        staged: impl IntoIterator<Item = &'a Value>,
        http: &ureq::Agent,
    ) -> Result<Vec<&'a Grant>, Failure> {
        self.load_scoped(intent.scope)?;
        let staged: Vec<_> = if self.explicit {
            Vec::new()
        } else {
            staged.into_iter().collect()
        };
        let action = Action::Enroll;
        let mut held = Vec::new();
        let mut github = None;
        for candidate in self.ordered(intent.scope) {
            if matches!(&candidate.signer, Signer::GitHub { .. }) {
                github = Some(candidate);
            } else {
                if let Signer::GitLab { token, .. } = &candidate.signer
                    && ci::claims(token)?.get("aud").and_then(Value::as_str) != Some(intent.origin)
                {
                    continue;
                }
                held.extend(candidate.grants(grants, action, &[]));
            }
        }
        for subject in staged {
            held.extend(grants.iter().filter(|grant| grant.subject == *subject));
        }
        if held.is_empty()
            && grants.iter().any(|grant| grant.subject[0] == "oidc")
            && let Some(candidate) = github
        {
            if let Signer::GitHub { endpoint, workload } = &mut candidate.signer {
                let token = endpoint.token(http, "hirsel-registry-whoami")?;
                *workload = Some(ci::github(&ci::claims(&token)?)?);
            }
            held.extend(candidate.grants(grants, action, &[]));
        }
        held.retain(|grant| grant.permits(action));
        if held.is_empty() {
            return Err(Refusal::refused(
                RefusalCode::RegistryRole,
                "no available signer belongs to the initial grant set; select an authorized signer with `--key` or `--agent-key`",
            ).into());
        }
        Ok(held)
    }

    pub(super) fn prepared_key(
        &mut self,
        path: &Path,
        key: keys::Key,
        subject: &Value,
    ) -> super::Result<()> {
        if key.subject() != *subject {
            return Err(Refusal::trust(
                "a prepared enrollment key no longer matches its grant",
            ));
        }
        if !self.explicit {
            self.environment
                .push(Candidate::key(path.display().to_string(), key));
        }
        Ok(())
    }

    pub(super) fn owner_for(&mut self, scope: &str, grants: &[Grant]) -> Result<Grant, Failure> {
        self.load_scoped(scope)?;
        let candidates = self.ordered(scope);
        let held = candidates
            .iter()
            .map(|candidate| candidate.grants(grants, Action::Rebind, &[]))
            .collect::<Vec<_>>();
        least_privileged(&held, Action::Rebind)
            .map(|(_, grant)| grant.clone())
            .ok_or_else(|| {
                Refusal::refused(
                    RefusalCode::RegistryRole,
                    "no available signer holds an owner grant on this scope",
                )
                .into()
            })
    }

    pub(super) fn recovery(key: keys::Key, source: String) -> Self {
        Self {
            explicit: true,
            environment: vec![Candidate::key(source, key)],
            store: None,
            scoped: BTreeMap::new(),
            local: Vec::new(),
        }
    }

    pub(super) fn discovered(
        &mut self,
        http: Option<&ureq::Agent>,
    ) -> Result<Vec<(Value, String)>, Failure> {
        use hirsel_pkg::package_manifest::name::registry_scope;
        if let Some(directory) = &self.store {
            let scopes = match std::fs::read_dir(directory) {
                Ok(entries) => entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .map(|name| name.replace('_', "/"))
                    .filter(|name| registry_scope(name))
                    .collect::<Vec<_>>(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(error.into()),
            };
            for scope in scopes {
                self.load_scoped(&scope)?;
            }
        }
        let mut found = Vec::new();
        for candidate in self
            .environment
            .iter_mut()
            .chain(self.scoped.values_mut().filter_map(Option::as_mut))
            .chain(&mut self.local)
        {
            let subject = match &mut candidate.signer {
                Signer::Key(key) => key.subject(),
                Signer::Agent(key) => key.subject.clone(),
                Signer::GitLab { workload, .. } => workload.subject(),
                Signer::GitHub { endpoint, workload } => {
                    if workload.is_none() {
                        let Some(http) = http else { continue };
                        let token = endpoint.token(http, "hirsel-registry-whoami")?;
                        *workload = Some(ci::github(&ci::claims(&token)?)?);
                    }
                    workload.as_ref().expect("GitHub workload").subject()
                }
            };
            found.push((subject, candidate.source.clone()));
        }
        Ok(found)
    }

    /// The key-store file for `scope`, read once: mode 0600 and a PEM key.
    fn load_scoped(&mut self, scope: &str) -> Result<(), Failure> {
        if self.explicit || self.scoped.contains_key(scope) {
            return Ok(());
        }
        let candidate = match &self.store {
            Some(store) => {
                let path = store.join(scope.replace('/', "_"));
                match File::options()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&path)
                {
                    Ok(file) => {
                        let shown = path.display().to_string();
                        if file.metadata()?.permissions().mode() & 0o077 != 0 {
                            return Err(format!(
                                "{shown}: a key-store file must be mode 0600 (chmod 600 {shown})"
                            )
                            .into());
                        }
                        let text = read_open(file, &path)?;
                        Some(Candidate::key(shown.clone(), keys::parse(&text, &shown)?))
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(format!("{}: {error}", path.display()).into()),
                }
            }
            None => None,
        };
        self.scoped.insert(scope.to_owned(), candidate);
        Ok(())
    }

    fn ordered(&mut self, scope: &str) -> Vec<&mut Candidate> {
        let scoped = self.scoped.get_mut(scope).and_then(Option::as_mut);
        self.environment
            .iter_mut()
            .chain(scoped)
            .chain(self.local.iter_mut())
            .collect()
    }

    /// Sign `intent` with the least-privileged candidate whose grant in `grants` permits
    /// `action`, or with the explicit signer when its grant permits it.
    pub(super) fn authorize(
        &mut self,
        intent: &Intent<'_>,
        grants: &[Grant],
        action: Action<'_>,
        http: Option<&ureq::Agent>,
    ) -> Result<Signed, Failure> {
        let value = intent.value();
        let bytes = serde_json::to_vec(&value)?;
        let audience = intent.audience(&bytes);
        let digest = Sha256::digest(&bytes).to_vec();
        self.load_scoped(intent.scope)?;
        let mut minted = None;
        let permits_workload = grants
            .iter()
            .any(|grant| grant.subject[0] == "oidc" && grant.permits(action));
        for candidate in self.ordered(intent.scope) {
            if let Signer::GitHub { endpoint, workload } = &mut candidate.signer
                && workload.is_none()
                && permits_workload
            {
                let http = http.ok_or("a GitHub Actions token needs network access")?;
                let token = endpoint.token(http, &audience)?;
                *workload = Some(ci::github(&ci::claims(&token)?)?);
                minted = Some(token);
            }
        }
        let mut candidates = self.ordered(intent.scope);
        let held: Vec<Vec<&Grant>> = candidates
            .iter()
            .map(|candidate| candidate.grants(grants, action, &digest))
            .collect();
        let Some((index, grant)) = least_privileged(&held, action) else {
            let tried = candidates
                .iter()
                .map(|candidate| format!("\n  {}", candidate.describe()))
                .collect::<String>();
            let message = if tried.is_empty() {
                format!("{}: no signer found", intent.scope)
            } else {
                format!(
                    "{}: no signer holds a grant permitting {}; tried:{tried}",
                    intent.scope, intent.action
                )
            };
            return Err(Refusal::refused(RefusalCode::RegistryRole, message).into());
        };
        let candidate = &mut *candidates[index];
        let report = format!(
            "{} ({}), {} of {}",
            ssh::fingerprint(&grant.subject),
            candidate.source,
            role_name(&grant.role),
            intent.scope
        );
        let proof = match &mut candidate.signer {
            Signer::Key(key) => BASE64.encode(key.sign(ssh::NAMESPACE, &bytes)?),
            Signer::Agent(key) => BASE64.encode(key.sign(ssh::NAMESPACE, &bytes)?),
            Signer::GitHub { endpoint, .. } => match minted {
                Some(token) => token,
                None => {
                    let http = http.ok_or("a GitHub Actions token needs network access")?;
                    endpoint.token(http, &audience)?
                }
            },
            Signer::GitLab { token, spent, .. } => {
                *spent = Some(digest);
                token.clone()
            }
        };
        Ok(Signed {
            subject: grant.subject.clone(),
            proof,
            report,
        })
    }
}

/// A non-key-list genesis is signed by the newly created owner.
pub(super) fn sign_genesis_owner(
    key: &keys::Key,
    intent: &Intent<'_>,
    path: &Path,
) -> Result<Signed, Failure> {
    let subject = key.subject();
    Ok(Signed {
        report: format!(
            "{} ({}), owner of {}",
            ssh::fingerprint(&subject),
            path.display(),
            intent.scope
        ),
        subject,
        proof: BASE64.encode(key.sign(ssh::NAMESPACE, &serde_json::to_vec(&intent.value())?)?),
    })
}

pub(super) fn role_name(role: &Role) -> &'static str {
    match role {
        Role::Owner => "owner",
        Role::Publisher { .. } => "publisher",
    }
}

pub(super) fn data_home() -> Option<PathBuf> {
    absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
}

fn absolute(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn agent_socket() -> Option<PathBuf> {
    std::env::var_os("SSH_AUTH_SOCK")
        .filter(|socket| !socket.is_empty())
        .map(PathBuf::from)
}

fn read_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    read_open(file, path)
}

fn read_open(mut file: File, path: &Path) -> Result<Zeroizing<Vec<u8>>, Failure> {
    if !file.metadata()?.is_file() {
        return Err(format!("{} must be a regular file", path.display()).into());
    }
    // Read into one guarded allocation so neither growth nor a read probe copies key bytes.
    let mut bytes = Zeroizing::new(vec![0; KEY_LIMIT + 1]);
    let mut len = 0;
    while len < bytes.len() {
        match file.read(&mut bytes[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    if len > KEY_LIMIT {
        return Err(format!("{} exceeds {KEY_LIMIT} bytes", path.display()).into());
    }
    bytes.truncate(len);
    Ok(bytes)
}

pub(super) fn private_file(path: &Path) -> Result<keys::Key, Failure> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
        return Err("the key file must have mode 0600".into());
    }
    let text = read_open(file, path)?;
    keys::parse(&text, &path.display().to_string())
}

pub(super) fn sign_legal(
    intent: &Intent<'_>,
    pinned: [u8; 32],
    path: Option<String>,
) -> super::contract::Result<Signed> {
    let path = path
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HIRSEL_SIGNING_KEY").map(PathBuf::from))
        .ok_or_else(|| Refusal::usage("takedown needs the offline legal key file"))?;
    let key = private_file(&path)
        .map_err(|_| Refusal::usage("cannot read the offline legal key file"))?;
    let keys::Key::Ed25519(ref pair) = key else {
        return Err(Refusal::refused(
            RefusalCode::RegistryAuthority,
            "takedown requires the pinned legal Ed25519 key in PKCS#8 format",
        ));
    };
    use ring::signature::KeyPair as _;
    if pair.public_key().as_ref() != pinned {
        return Err(Refusal::refused(
            RefusalCode::RegistryAuthority,
            "the supplied key does not match the pinned legal key",
        ));
    }
    sign_genesis_owner(&key, intent, &path)
        .map(|mut signed| {
            signed.report = format!(
                "{} ({}), legal key",
                ssh::fingerprint(&signed.subject),
                path.display()
            );
            signed
        })
        .map_err(Refusal::internal)
}

pub(super) fn agent_subject(fingerprint: &str) -> Result<Value, Failure> {
    let socket = agent_socket().ok_or("--agent needs SSH_AUTH_SOCK")?;
    agent::identities(&socket)?
        .into_iter()
        .find(|key| {
            ssh::fingerprint(&key.subject)
                .split_once(' ')
                .is_some_and(|(_, print)| print == fingerprint)
        })
        .map(|key| key.subject)
        .ok_or_else(|| Refusal::usage("ssh-agent has no key with that fingerprint").into())
}
