//! Operator contexts saved by login. Resolution never consults the current package.
use super::{Observer, PIN_WAIT, pairing, transport};
use crate::launcher::session::Wire;
use crate::operator::{self, Answer, Ask, Connection};
use hirsel_cli_output::Failure;
use hirsel_core_ids::hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Endpoint {
    Host { addr: String, pin: String },
    Local { state: PathBuf },
}

#[derive(Clone, Deserialize, Serialize)]
struct Pin {
    #[serde(flatten)]
    endpoint: Endpoint,
    authority: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Contexts {
    active: Option<String>,
    entries: BTreeMap<String, Pin>,
}

#[derive(Serialize)]
pub struct Target {
    #[serde(flatten)]
    pin: Pin,
    source: PathBuf,
    context: Option<String>,
    #[serde(skip)]
    bounds: std::cell::OnceCell<operator::Bounds>,
}

// A pin may live in a directory owned by root or the operator. A sticky system
// temporary directory protects its operator-owned children against replacement.
pub(super) fn trusted_path(path: &Path, uid: u32) -> Result<(), Failure> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(Failure::context("expected an absolute path without '..'"));
    }
    for parent in path.ancestors().skip(1) {
        let meta = fs::symlink_metadata(parent).map_err(Failure::context)?;
        if !meta.is_dir() {
            return Err(Failure::context(format!(
                "untrusted directory {}",
                parent.display()
            )));
        }
        if meta.uid() != uid && meta.uid() != 0 {
            let config_dir = if parent.file_name().is_some_and(|name| name == "hirsel") {
                parent.parent()
            } else {
                operator::installed_config_hint(parent, meta.uid())
            };
            let detail = match operator::service_user_hint(uid, meta.uid(), config_dir) {
                Some(hint) => format!("untrusted directory {}: {hint}", parent.display()),
                None => format!("untrusted directory {}", parent.display()),
            };
            return Err(Failure::context(detail));
        }
        if meta.mode() & 0o022 != 0 && !(meta.uid() == 0 && meta.mode() & 0o1000 != 0) {
            return Err(Failure::context(format!(
                "untrusted directory {}",
                parent.display()
            )));
        }
        #[cfg(any(test, feature = "host-test-fixtures"))]
        if super::test_root::is_ceiling(parent) {
            break;
        }
    }
    Ok(())
}

fn configuration() -> Result<PathBuf, Failure> {
    hirsel_config_schema::user_config::path()
        .and_then(|path| path.parent().map(Path::to_owned))
        .ok_or_else(|| Failure::context("no workstation configuration directory"))
}

pub(super) fn read_private(path: &Path) -> io::Result<File> {
    read_private_for_uid(path, operator::operator_uid())
}

fn read_private_for_uid(path: &Path, uid: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.is_file() && meta.uid() != uid {
        let config_dir = path
            .parent()
            .filter(|dir| dir.file_name().is_some_and(|name| name == "hirsel"))
            .and_then(Path::parent);
        let detail = match operator::service_user_hint(uid, meta.uid(), config_dir) {
            Some(hint) => format!(
                "expected an operator-owned private file ({}): {hint}",
                path.display()
            ),
            None => "expected an operator-owned private file".into(),
        };
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, detail));
    }
    if !meta.is_file() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected an operator-owned private file",
        ));
    }
    Ok(file)
}

fn missing_context_hint(
    source: &Path,
    current_uid: u32,
    installed_state: &Path,
    installed_config: &Path,
) -> Option<String> {
    let owner_uid = fs::symlink_metadata(installed_state)
        .ok()
        .filter(|meta| meta.is_dir())
        .map(|meta| meta.uid())
        .or_else(|| {
            fs::symlink_metadata(installed_config)
                .ok()
                .filter(|meta| meta.is_dir())
                .map(|meta| meta.uid())
        })?;
    let hint = operator::service_user_hint(current_uid, owner_uid, Some(installed_config))?;
    Some(format!(
        "no host context at {}; host state {} is {hint}",
        source.display(),
        installed_state.display()
    ))
}

fn private_home(dir: &Path) -> Result<(), Failure> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(Failure::io)?;
    trusted_path(&dir.join("contexts.json"), operator::operator_uid())
}

fn load(path: &Path) -> Result<Contexts, Failure> {
    let file = read_private(path).map_err(Failure::context)?;
    let bytes = hirsel_config_schema::read_bounded(file).map_err(Failure::context)?;
    serde_json::from_slice(&bytes).map_err(Failure::context)
}

fn identity_file(
    dir: &Path,
    name: &str,
    generate: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<File> {
    let path = dir.join(name);
    trusted_path(&path, operator::operator_uid()).map_err(io::Error::other)?;
    match read_private(&path) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut staged = tempfile::NamedTempFile::new_in(dir)?;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
            generate(staged.as_file_mut())?;
            let (_, staged) = staged.into_parts();
            match hirsel_durable_publish::durable_publish_new(&staged, &path) {
                Ok(()) => drop(staged.keep()?),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
            read_private(&path)
        }
        Err(e) => Err(e),
    }
}

pub fn identity(dir: &Path) -> io::Result<transport::tls::Identity> {
    use ring::signature::Ed25519KeyPair;
    let file = identity_file(dir, "operator-ed25519.pk8", |file| {
        let key = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| io::Error::other("Ed25519 key generation failed"))?;
        file.write_all(key.as_ref())
    })?;
    let mut bytes = Vec::new();
    file.take(256).read_to_end(&mut bytes)?;
    transport::tls::Identity::from_pkcs8(bytes)
}

pub(crate) fn pairing_identity(dir: &Path) -> io::Result<hirsel_core_net::sign_key::Generated> {
    use hirsel_core_net::{key_wrap::SignAlg, mldsa65, sign_key};
    let file = identity_file(dir, "operator-pair-mldsa65.pk8", |file| {
        let key = sign_key::generate_host(SignAlg::MlDsa65)
            .map_err(|_| io::Error::other("pairing key generation failed"))?;
        file.write_all(&key.document)
    })?;
    let mut document = zeroize::Zeroizing::new(Vec::with_capacity(mldsa65::DOCUMENT_LEN + 1));
    file.take(mldsa65::DOCUMENT_LEN as u64 + 1)
        .read_to_end(&mut document)?;
    let seed = mldsa65::seed(&document).ok_or_else(|| io::Error::other("invalid pairing key"))?;
    Ok(sign_key::Generated {
        public: mldsa65::public(seed),
        document,
    })
}

fn save(dir: &Path, name: String, pin: Pin) -> Result<(), Failure> {
    // Serialize the read-modify-write across concurrent logins on this workstation.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("contexts.lock"))
        .map_err(Failure::io)?;
    lock.lock().map_err(Failure::io)?;
    let path = dir.join("contexts.json");
    let mut contexts = if path.exists() {
        load(&path)?
    } else {
        Contexts::default()
    };
    contexts.entries.insert(name.clone(), pin);
    contexts.active = Some(name);
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(Failure::io)?;
    serde_json::to_writer(&mut staged, &contexts).map_err(Failure::context)?;
    let (_, staged) = staged.into_parts();
    hirsel_durable_publish::durable_publish(&staged, &path).map_err(Failure::io)?;
    staged.keep().map(drop).map_err(|e| Failure::io(e.error))
}

pub fn login(req: hirsel_cli_args::Request<hirsel_cli_args::LoginOption>) -> Result<(), Failure> {
    use hirsel_cli_args::LoginOption::*;
    let target = req
        .positional
        .ok_or_else(|| Failure::input("host", "name the host or local state directory"))?;
    let dir = configuration()?;
    private_home(&dir)?;
    let mut consumed = None;
    let (name, authority, endpoint) = match req.options.as_slice() {
        [LocalOperator] => {
            let state = std::path::absolute(&target).map_err(Failure::io)?;
            let mut conn = local(&state)?;
            let authority = identify(&mut conn)?;
            ("local".into(), authority, Endpoint::Local { state })
        }
        [Invitation(path)] => {
            crate::host::disable_pairing_core_dumps().map_err(Failure::io)?;
            let key = identity(&dir).map_err(Failure::io)?;
            let path = std::path::absolute(path).map_err(Failure::io)?;
            let (invitation, file) = pairing::Invitation::open(&path).map_err(Failure::io)?;
            consumed = Some((path, file));
            let identity = pairing_identity(&dir).map_err(Failure::io)?;
            let paired =
                pairing::connect(&target, invitation, &identity, &key).map_err(Failure::io)?;
            let pin = hex::encode(&paired.host_key);
            let endpoint = Endpoint::Host {
                addr: target.clone(),
                pin,
            };
            (target, paired.catalog, endpoint)
        }
        _ => {
            return Err(Failure::input(
                "invitation",
                "use login HOST --invitation FILE or login STATE --local",
            ));
        }
    };
    save(
        &dir,
        name,
        Pin {
            endpoint,
            authority: format!("{authority:032x}"),
        },
    )?;
    if let Some((path, file)) = consumed {
        pairing::remove_consumed_file(&path, file).map_err(Failure::io)?;
    }
    Ok(())
}

pub fn pair(req: hirsel_cli_args::Request<hirsel_cli_args::HostPairOption>) -> Result<(), Failure> {
    let path = req
        .positional
        .ok_or_else(|| Failure::input("file", "host pair requires FILE"))?;
    let name = req
        .options
        .first()
        .map(|hirsel_cli_args::HostPairOption::Context(name)| name.as_str());
    let target = Target::resolve(name)?;
    let state = target.state()?;
    let socket = local_socket(state, pairing::LOCAL_SOCKET)?;
    socket
        .set_read_timeout(Some(PIN_WAIT))
        .map_err(Failure::io)?;
    crate::host::disable_pairing_core_dumps().map_err(Failure::io)?;
    pairing::Invitation::read(socket)
        .and_then(|invite| invite.save(Path::new(&path)))
        .map_err(Failure::io)
}

/// Built-in host groups whose canonical name carries its own `@<version>` suffix.
const BUILTIN_VERSIONED_GROUPS: &[&str] = &["certs@1"];

pub fn selection(written: Option<&str>) -> Result<Option<(&str, Option<u64>)>, Failure> {
    let Some(written) = written else {
        return Ok(None);
    };
    let bad = || Failure::input("group", "expected NAME[@INCARNATION]");
    for &builtin in BUILTIN_VERSIONED_GROUPS {
        if let Some(rest) = written.strip_prefix(builtin) {
            if rest.is_empty() {
                return Ok(Some((builtin, None)));
            }
            if let Some(id) = rest.strip_prefix('@') {
                let incarnation = id.parse().map_err(|_| bad())?;
                return Ok(Some((builtin, Some(incarnation))));
            }
        }
    }
    let (name, incarnation) = match written.split_once('@') {
        Some((name, id)) => (name, Some(id.parse().map_err(|_| bad())?)),
        None => (written, None),
    };
    if name.is_empty() {
        return Err(bad());
    }
    Ok(Some((name, incarnation)))
}

fn local_socket(state: &Path, leaf: &str) -> Result<std::os::unix::net::UnixStream, Failure> {
    let uid = operator::operator_uid();
    trusted_path(state, uid)?;
    operator::check_state(state).map_err(Failure::context)?;
    let path = state.join(leaf);
    let meta = fs::symlink_metadata(&path).map_err(Failure::io)?;
    if meta.file_type().is_socket() && meta.uid() != uid {
        let detail = match operator::service_user_hint(
            uid,
            meta.uid(),
            operator::installed_config_hint(state, meta.uid()),
        ) {
            Some(hint) => format!("{leaf} must be an operator-owned socket with mode 0600: {hint}"),
            None => format!("{leaf} must be an operator-owned socket with mode 0600"),
        };
        return Err(Failure::context(detail));
    }
    if !meta.file_type().is_socket() || meta.mode() & 0o777 != 0o600 {
        return Err(Failure::context(format!(
            "{leaf} must be an operator-owned socket with mode 0600"
        )));
    }
    let socket = std::os::unix::net::UnixStream::connect(path).map_err(Failure::io)?;
    let peer = hirsel_host_tools::peer_uid(&socket).map_err(Failure::io)?;
    if peer != uid {
        let detail = match operator::service_user_hint(
            uid,
            peer,
            operator::installed_config_hint(state, peer),
        ) {
            Some(hint) => format!("the socket's listener is another user: {hint}"),
            None => "the socket's listener is another user".into(),
        };
        return Err(Failure::context(detail));
    }
    Ok(socket)
}

fn local(state: &Path) -> Result<Connection, Failure> {
    let socket = local_socket(state, hirsel_bundled::OPERATOR_SOCKET)?;
    let (_, policy) = crate::launcher::admit::read_envelope(state).map_err(Failure::io)?;
    let conn = Connection::stream(socket, policy.reply_bytes);
    conn.set_read_timeout(Some(PIN_WAIT)).map_err(Failure::io)?;
    Ok(conn)
}

fn identify(conn: &mut Connection) -> Result<u128, Failure> {
    conn.send(&Ask::Identify).map_err(Failure::io)?;
    match conn.recv().map_err(Failure::io)? {
        Some(Answer::Catalog(hi, lo)) => Ok(u128::from(hi) << 64 | u128::from(lo)),
        Some(Answer::Error(class, detail)) => Err(Failure::authority(class, detail)),
        Some(_) => Err(Failure::damaged("unexpected catalog handshake")),
        None => Err(Failure::disconnected()),
    }
}

impl Target {
    pub fn authority(&self) -> Result<u128, Failure> {
        hirsel_cli_args::catalog_id(&self.pin.authority)
            .ok_or_else(|| Failure::context("invalid catalog identity"))
    }

    pub fn is_local(&self) -> bool {
        matches!(self.pin.endpoint, Endpoint::Local { .. })
    }

    pub fn state(&self) -> Result<&Path, Failure> {
        let Endpoint::Local { state } = &self.pin.endpoint else {
            return Err(Failure::context(
                "this operation requires access to the host's local files",
            ));
        };
        trusted_path(state, operator::operator_uid())?;
        operator::check_state(state).map_err(Failure::context)?;
        Ok(state)
    }

    pub fn resolve(selected: Option<&str>) -> Result<Self, Failure> {
        let path = selected.map(Path::new).filter(|path| path.is_absolute());
        let source = match path {
            Some(path) => path.to_owned(),
            None => configuration()?.join("contexts.json"),
        };
        trusted_path(&source, operator::operator_uid())?;
        let mut contexts: Contexts = match read_private(&source) {
            Ok(file) => {
                let bytes = hirsel_config_schema::read_bounded(file).map_err(Failure::context)?;
                serde_json::from_slice(&bytes).map_err(Failure::context)?
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound && path.is_none() => {
                if let Some(detail) = missing_context_hint(
                    &source,
                    operator::operator_uid(),
                    Path::new(crate::launcher::up::STATE),
                    Path::new(crate::launcher::up::KEY_CONFIG),
                ) {
                    return Err(Failure::context(detail));
                }
                return Err(Failure::context(err));
            }
            Err(err) => return Err(Failure::context(err)),
        };
        let name = selected
            .filter(|_| path.is_none())
            .map(str::to_owned)
            .or(contexts.active)
            .ok_or_else(|| Failure::context("no active host context"))?;
        let pin = contexts
            .entries
            .remove(&name)
            .ok_or_else(|| Failure::context("unknown host context"))?;
        Ok(Self {
            pin,
            source,
            context: Some(name),
            bounds: Default::default(),
        })
    }

    pub fn exchange(&self, authority: u128, request: &Ask) -> Result<Answer, Failure> {
        self.query(authority, request, None)
    }

    pub fn query(
        &self,
        authority: u128,
        request: &Ask,
        wait: Option<&super::wait::Wait>,
    ) -> Result<Answer, Failure> {
        if let Some(w) = wait {
            w.remaining()?;
        }
        let mut conn = self.open(authority, wait.map(super::wait::Wait::observer))?;
        self.send(&mut conn, authority, request)?;
        conn.recv()
            .map_err(Failure::io)?
            .ok_or_else(Failure::disconnected)
    }

    pub fn send(
        &self,
        conn: &mut Connection,
        authority: u128,
        request: &Ask,
    ) -> Result<(), Failure> {
        conn.send(&Ask::Pinned(
            (authority >> 64) as u64,
            authority as u64,
            request.encode(),
        ))
        .map_err(Failure::io)
    }

    pub fn open(&self, authority: u128, observer: Option<Observer>) -> Result<Connection, Failure> {
        if matches!(self.pin.endpoint, Endpoint::Host { .. }) {
            let bounds = self.bounds(authority, observer)?;
            let mut conn = self.open_identified(authority, observer)?;
            conn.limit_replies(bounds.reply_bytes);
            Ok(conn)
        } else {
            self.open_identified(authority, observer)
        }
    }

    fn open_identified(
        &self,
        authority: u128,
        observer: Option<Observer>,
    ) -> Result<Connection, Failure> {
        if self.authority()? != authority {
            return Err(Failure::context(
                "operation and context must pin the same catalog",
            ));
        }
        let mut conn = match &self.pin.endpoint {
            Endpoint::Local { state } => local(state)?,
            Endpoint::Host { addr, pin } => {
                let pin = hex::decode(pin)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| Failure::context("invalid host Ed25519 pin"))?;
                let key = identity(&configuration()?).map_err(Failure::io)?;
                transport::connect(addr, pin, key, observer).map_err(Failure::io)?
            }
        };
        if let Some(observer) = observer {
            conn.observe(observer).map_err(Failure::io)?;
        } else {
            conn.set_read_timeout(Some(PIN_WAIT)).map_err(Failure::io)?;
        }
        if identify(&mut conn)? != authority {
            return Err(Failure::context("catalog identity changed"));
        }
        Ok(conn)
    }

    pub fn bounds(
        &self,
        authority: u128,
        observer: Option<Observer>,
    ) -> Result<operator::Bounds, Failure> {
        if let Some(bounds) = self.bounds.get() {
            return Ok(bounds.clone());
        }
        let bounds = match &self.pin.endpoint {
            Endpoint::Local { state } => {
                let (limits, policy) =
                    crate::launcher::admit::read_envelope(state).map_err(Failure::io)?;
                super::bounds::to_wire(&limits, policy, state).map_err(Failure::io)?
            }
            Endpoint::Host { .. } => {
                let mut conn = self.open_identified(authority, observer)?;
                self.send(&mut conn, authority, &Ask::Bounds)?;
                match conn.recv().map_err(Failure::io)? {
                    Some(Answer::Bounds(bounds)) => bounds,
                    Some(Answer::Error(c, detail)) => return Err(Failure::authority(c, detail)),
                    _ => return Err(Failure::damaged("expected operator bounds")),
                }
            }
        };
        bounds.validate().map_err(Failure::damaged)?;
        let _ = self.bounds.set(bounds.clone());
        Ok(bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn context_uid_mismatch_and_missing_context_emit_actionable_sudo_hint() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let creds = root.join("hirsel-credentials");
        let hirsel_dir = creds.join("hirsel");
        let state = root.join("hirsel-state");
        fs::create_dir_all(&hirsel_dir).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::set_permissions(&creds, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&hirsel_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let ctx_file = hirsel_dir.join("contexts.json");
        fs::write(&ctx_file, r#"{"active":null,"entries":{}}"#).unwrap();
        fs::set_permissions(&ctx_file, fs::Permissions::from_mode(0o600)).unwrap();

        let owner_uid = fs::symlink_metadata(&state).unwrap().uid();
        let simulated_caller_uid = if owner_uid == 0 { 1000 } else { 0 };

        let missing = missing_context_hint(
            Path::new("/root/.config/hirsel/contexts.json"),
            simulated_caller_uid,
            &state,
            &creds,
        )
        .expect("missing context hint");
        assert!(missing.contains("sudo -u "), "{missing}");
        assert!(
            missing.contains(&format!("XDG_CONFIG_HOME={}", creds.display())),
            "{missing}"
        );
        assert!(missing.contains(&state.display().to_string()), "{missing}");

        if owner_uid != 0 {
            let untrusted = trusted_path(&ctx_file, 0).unwrap_err().to_string();
            assert!(untrusted.contains("untrusted directory"), "{untrusted}");
            assert!(untrusted.contains("sudo -u "), "{untrusted}");
            assert!(
                untrusted.contains(&format!("XDG_CONFIG_HOME={}", creds.display())),
                "{untrusted}"
            );
        }

        let priv_err = read_private_for_uid(&ctx_file, simulated_caller_uid).unwrap_err();
        assert_eq!(priv_err.kind(), io::ErrorKind::PermissionDenied);
        let priv_msg = priv_err.to_string();
        assert!(
            priv_msg.contains("expected an operator-owned private file"),
            "{priv_msg}"
        );
        assert!(priv_msg.contains("sudo -u "), "{priv_msg}");
        assert!(
            priv_msg.contains(&format!("XDG_CONFIG_HOME={}", creds.display())),
            "{priv_msg}"
        );
    }
}
