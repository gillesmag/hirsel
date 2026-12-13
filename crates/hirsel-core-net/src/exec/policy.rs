//! The launch request and the policy it pins (EXEC-1 and EXEC-2).
use super::{ArgToken, ExecRules, Form, ProfileRules, valid_key, valid_name};
use hirsel_config_schema::{Config, Limits, exec_v1};
use hirsel_core_ids::Sha256Digest;
use ring::digest::{Context, SHA256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const GRANT_SYNTAX: &str = "Exec requires --grant 'Exec=FILE NAME[,NAME]'";

#[derive(Clone, Debug, serde::Serialize)]
pub struct Request {
    pub file: String,
    pub names: Vec<String>,
}

impl Request {
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let (file, names) = text.rsplit_once(' ').ok_or(GRANT_SYNTAX)?;
        let names = names.split(',').map(str::to_owned).collect::<Vec<_>>();
        Self::new(file.into(), names)
    }

    pub fn new(file: String, names: Vec<String>) -> Result<Self, &'static str> {
        let mut seen = std::collections::BTreeSet::new();
        if file.is_empty()
            || names.is_empty()
            || file.as_bytes().contains(&0)
            || !names
                .iter()
                .all(|name| valid_name(name) && seen.insert(name))
        {
            return Err(GRANT_SYNTAX);
        }
        Ok(Self { file, names })
    }

    pub fn text(&self) -> String {
        format!("{} {}", self.file, self.names.join(","))
    }

    pub fn load(&self) -> Result<Policy, String> {
        self.load_from(Path::new(""))
    }

    /// The policy in this request's file under `workdir`. The directory that
    /// holds the file is the installation root of its installed profiles.
    pub fn load_from(&self, workdir: &Path) -> Result<Policy, String> {
        let path = workdir.join(&self.file);
        use std::os::unix::ffi::OsStrExt;
        let refuse = |what: &str, error: std::io::Error| {
            self.policy_refusal(workdir, format_args!("could not {what}: {error}"))
        };
        let file = std::fs::File::open(&path).map_err(|e| refuse("read", e))?;
        let source = hirsel_config_schema::read_bounded(&file)
            .and_then(|bytes| String::from_utf8(bytes).map_err(std::io::Error::other))
            .map_err(|e| refuse("read", e))?;
        let real = crate::host::real_path(&file, &path).map_err(|e| refuse("resolve", e))?;
        let real = PathBuf::from(std::ffi::OsStr::from_bytes(real.to_bytes()));
        Policy::parse(&source, &self.names, real.parent())
            .map_err(|reason| self.policy_refusal(workdir, reason))
    }

    /// The policy in `source`: the text of this request's file, or the error
    /// reading it. A policy read this way has no installation root, so it
    /// refuses an installed profile.
    pub fn read_from(
        &self,
        workdir: &Path,
        source: std::io::Result<String>,
    ) -> Result<Policy, String> {
        let source = source.map_err(|error| {
            self.policy_refusal(workdir, format_args!("could not read: {error}"))
        })?;
        Policy::parse(&source, &self.names, None)
            .map_err(|reason| self.policy_refusal(workdir, reason))
    }

    /// The policy in `source`, the text of this request's file read beneath the
    /// installation root `root` (`InstalledExec`). The directory that holds the
    /// file there is the installation root of its installed profiles.
    pub fn read_installed(
        &self,
        root: &Path,
        source: std::io::Result<String>,
    ) -> Result<Policy, String> {
        let source = source
            .map_err(|error| self.policy_refusal(root, format_args!("could not read: {error}")))?;
        let holder = match Path::new(&self.file).parent() {
            Some(parent) if !parent.as_os_str().is_empty() => root.join(parent),
            _ => root.to_path_buf(),
        };
        Policy::parse(&source, &self.names, Some(&holder))
            .map_err(|reason| self.policy_refusal(root, reason))
    }

    pub fn check_digest(
        &self,
        workdir: &Path,
        policy: &Policy,
        expected: [u8; 32],
    ) -> Result<(), String> {
        if policy.digest == expected {
            Ok(())
        } else {
            Err(self.policy_refusal(
                workdir,
                "launch policy digest differs from the build binding",
            ))
        }
    }

    fn policy_refusal(&self, workdir: &Path, reason: impl std::fmt::Display) -> String {
        hirsel_core_ids::launch::path_grant_refusal(
            &format!("Exec[{}] policy", self.names.join(",")),
            Path::new(&self.file),
            workdir,
            reason,
        )
    }
}

pub struct Profile {
    /// The host path of the image. For an installed profile it is the
    /// installation root joined with `written.image`.
    pub image: String,
    pub pin: Sha256Digest,
    pub argv0: String,
    pub forms: Vec<Form>,
    pub fixed: BTreeMap<String, String>,
    pub caller_keys: Vec<String>,
    /// Each cwd label's host directory, resolved like `image`.
    pub dirs: BTreeMap<String, String>,
    pub terminal: bool,
    /// Whether `written` is relative to the installation root.
    pub install: bool,
    /// The image and directories as the policy writes them, which the digest
    /// binds. For an installed profile they omit the root, so moving the
    /// installation keeps the digest.
    pub written: Written,
}

pub struct Written {
    pub image: String,
    pub dirs: BTreeMap<String, String>,
}

/// The installed files of a policy (EXEC-2): a target and each root-relative
/// destination with its SHA-256. `root` is where the launch found the policy.
pub struct Installation {
    pub root: Option<PathBuf>,
    pub target: String,
    pub files: BTreeMap<String, Sha256Digest>,
}

pub use crate::host::HOST_TARGET;

/// A destination beneath an installation root: `/`-separated, non-empty
/// components, none `.` or `..`, and no NUL.
fn relative(path: &str) -> Result<(), &'static str> {
    if path.starts_with('/') {
        return Err("is absolute; an install path is relative to the installation root");
    }
    if path.as_bytes().contains(&0) {
        return Err("contains NUL");
    }
    for component in path.split('/') {
        match component {
            "" => return Err("has an empty component"),
            "." | ".." => return Err("leaves the installation through `.` or `..`"),
            _ => {}
        }
    }
    Ok(())
}

impl Installation {
    fn parse(raw: exec_v1::Install, root: Option<&Path>) -> Result<Self, String> {
        if raw.target.is_empty() || raw.target.as_bytes().contains(&0) {
            return Err("Exec install: target must be a non-empty target name".into());
        }
        let mut files = BTreeMap::new();
        let mut folded = BTreeMap::new();
        for (path, sha256) in raw.files {
            relative(&path).map_err(|why| format!("Exec install `{path}`: {why}"))?;
            let pin = Sha256Digest::parse(&sha256).ok_or_else(|| {
                format!("Exec install `{path}`: sha256 must be 64 lowercase hex digits")
            })?;
            // Two destinations collide when they differ only in ASCII case, so a
            // case-insensitive file system holds one file for both.
            if let Some(other) = folded.insert(path.to_ascii_lowercase(), path.clone()) {
                return Err(format!(
                    "Exec install `{path}`: duplicate destination of `{other}`"
                ));
            }
            files.insert(path, pin);
        }
        for path in folded.keys() {
            let mut at = path.as_str();
            while let Some((parent, _)) = at.rsplit_once('/') {
                if let Some(file) = folded.get(parent) {
                    return Err(format!(
                        "Exec install `{file}`: duplicate destination as a file and a directory"
                    ));
                }
                at = parent;
            }
        }
        Ok(Self {
            root: root.map(Path::to_path_buf),
            target: raw.target,
            files,
        })
    }

    /// Whether `dir` is the root (`.`) or a directory that holds an installed file.
    fn holds_dir(&self, dir: &str) -> bool {
        dir == "."
            || self.files.keys().any(|file| {
                file.strip_prefix(dir)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
    }

    fn encode(&self, digest: &mut Context) -> Option<()> {
        text(digest, self.target.as_bytes())?;
        count(digest, self.files.len())?;
        for (path, pin) in &self.files {
            text(digest, path.as_bytes())?;
            digest.update(&pin.0);
        }
        Some(())
    }
}

impl Profile {
    fn parse(
        raw: exec_v1::Profile,
        install: Option<&Installation>,
    ) -> Result<Self, std::borrow::Cow<'static, str>> {
        let absolute = |path: &str| Path::new(path).is_absolute() && !path.as_bytes().contains(&0);
        let written = Written {
            image: raw.image.clone(),
            dirs: raw.dirs.iter().cloned().collect(),
        };
        let pin =
            Sha256Digest::parse(&raw.sha256).ok_or("sha256 must be 64 lowercase hex digits")?;
        if raw.dirs.is_empty() || raw.dirs.iter().any(|(label, _)| !valid_name(label)) {
            return Err("every profile needs at least one valid cwd label".into());
        }
        let is_install = raw.installed;
        let (image, dirs) = if is_install {
            let install =
                install.ok_or("an installed profile needs the policy's install record")?;
            relative(&raw.image).map_err(|why| format!("install image `{}` {why}", raw.image))?;
            let Some(installed) = install.files.get(&raw.image) else {
                return Err(
                    format!("install image `{}` is not an installed file", raw.image).into(),
                );
            };
            if *installed != pin {
                return Err(format!(
                    "pin differs from the install record's SHA-256 of `{}`",
                    raw.image
                )
                .into());
            }
            for (label, dir) in &raw.dirs {
                if dir != "." {
                    relative(dir).map_err(|why| format!("cwd label {label:?} `{dir}` {why}"))?;
                }
                if !install.holds_dir(dir) {
                    return Err(format!(
                        "cwd label {label:?} `{dir}` is not an installed directory"
                    )
                    .into());
                }
            }
            let root = install.root.as_deref().ok_or(
                "an installed profile needs a policy file the launch reads from a host path",
            )?;
            let host = |path: &str| {
                let path = if path == "." {
                    root.to_path_buf()
                } else {
                    root.join(path)
                };
                path.into_os_string()
                    .into_string()
                    .map_err(|_| "the installation root is not UTF-8")
            };
            (
                host(&raw.image)?,
                raw.dirs
                    .iter()
                    .map(|(label, dir)| Ok((label.clone(), host(dir)?)))
                    .collect::<Result<_, &'static str>>()?,
            )
        } else {
            if !absolute(&raw.image) {
                return Err("image path must be absolute and contain no NUL".into());
            }
            if raw.dirs.iter().any(|(_, dir)| !absolute(dir)) {
                return Err("cwd labels must name absolute paths without NUL".into());
            }
            (raw.image, written.dirs.clone())
        };
        if raw.argv0.as_bytes().contains(&0) {
            return Err("argv0 contains NUL".into());
        }
        let forms = raw
            .args
            .into_iter()
            .map(|tokens| {
                Form::new(
                    tokens
                        .into_iter()
                        .map(|token| match token {
                            exec_v1::Arg::Any => ArgToken::Any,
                            exec_v1::Arg::Rest => ArgToken::Rest,
                            exec_v1::Arg::Lit(literal) => ArgToken::Lit(literal.into_bytes()),
                        })
                        .collect(),
                )
                .ok_or("argument form contains NUL or nonfinal Rest")
            })
            .collect::<Result<_, _>>()?;
        let mut fixed = BTreeMap::new();
        let mut caller_keys = Vec::new();
        for (key, value) in raw.env {
            if !valid_key(&key) {
                return Err("invalid environment key".into());
            }
            match value {
                exec_v1::EnvValue::Caller => caller_keys.push(key),
                exec_v1::EnvValue::Fixed(value) => {
                    if value.as_bytes().contains(&0) {
                        return Err("NUL in environment value".into());
                    }
                    fixed.insert(key, value);
                }
            }
        }
        caller_keys.sort_unstable();
        Ok(Self {
            image,
            pin,
            argv0: raw.argv0,
            forms,
            fixed,
            caller_keys,
            dirs,
            terminal: raw.terminal,
            install: is_install,
            written,
        })
    }

    /// The profile's digest encoding. A host image and its labels are
    /// absolute and an install one relative, so the written paths tell the
    /// two kinds apart.
    fn encode(&self, digest: &mut Context) -> Option<()> {
        text(digest, self.written.image.as_bytes())?;
        digest.update(&self.pin.0);
        text(digest, self.argv0.as_bytes())?;
        count(digest, self.forms.len())?;
        for form in &self.forms {
            count(digest, form.len())?;
            for token in form.tokens() {
                match token {
                    ArgToken::Lit(literal) => {
                        digest.update(&[0]);
                        text(digest, literal)?;
                    }
                    ArgToken::Any => digest.update(&[1]),
                    ArgToken::Rest => digest.update(&[2]),
                }
            }
        }
        map(digest, &self.fixed)?;
        count(digest, self.caller_keys.len())?;
        for key in &self.caller_keys {
            text(digest, key.as_bytes())?;
        }
        map(digest, &self.written.dirs)?;
        digest.update(&[u8::from(self.terminal)]);
        Some(())
    }
}

fn count(digest: &mut Context, count: usize) -> Option<()> {
    digest.update(&u32::try_from(count).ok()?.to_le_bytes());
    Some(())
}

fn text(digest: &mut Context, value: &[u8]) -> Option<()> {
    count(digest, value.len())?;
    digest.update(value);
    Some(())
}

fn map(digest: &mut Context, rows: &BTreeMap<String, String>) -> Option<()> {
    count(digest, rows.len())?;
    for (key, value) in rows {
        text(digest, key.as_bytes())?;
        text(digest, value.as_bytes())?;
    }
    Some(())
}

pub struct Policy {
    pub profiles: BTreeMap<String, Profile>,
    pub install: Option<Installation>,
    pub digest: [u8; 32],
}

impl Policy {
    fn parse(source: &str, names: &[String], root: Option<&Path>) -> Result<Self, String> {
        let policy = exec_v1::Policy::read(source.as_bytes(), Limits::default())
            .map_err(|error| format!("Exec[{}]: {error}", names.join(",")))?;
        let install = policy
            .install
            .map(|raw| Installation::parse(raw, root))
            .transpose()?;
        let mut profiles = BTreeMap::new();
        for (name, raw) in policy.profiles {
            let profile = Profile::parse(raw, install.as_ref())
                .map_err(|why| format!("Exec[{name:?}]: {why}"))?;
            if !valid_name(&name) {
                return Err(format!("Exec[{name:?}]: invalid profile name"));
            }
            if names.contains(&name) {
                profiles.insert(name, profile);
            }
        }
        let mut digest = Context::new(&SHA256);
        digest.update(b"hirsel.exec-policy.v2");
        count(&mut digest, profiles.len()).ok_or("too many Exec profiles")?;
        for name in names {
            if !profiles.contains_key(name) {
                return Err(format!("Exec[{name:?}]: unknown profile"));
            }
        }
        for (name, profile) in &profiles {
            text(&mut digest, name.as_bytes())
                .and_then(|()| profile.encode(&mut digest))
                .ok_or_else(|| format!("Exec[{name:?}]: policy field exceeds u32"))?;
        }
        // The install record follows the profiles, so a policy without one keeps
        // its digest. Its files bind every installed byte the profiles rely on.
        if let Some(install) = &install {
            install
                .encode(&mut digest)
                .ok_or("Exec install: record field exceeds u32")?;
        }
        let digest = digest.finish().as_ref().try_into().unwrap();
        Ok(Self {
            profiles,
            install,
            digest,
        })
    }

    pub fn rules(&self) -> ExecRules {
        ExecRules::host(
            self.profiles
                .iter()
                .map(|(name, profile)| {
                    (
                        name.clone(),
                        ProfileRules::host(
                            profile.forms.clone(),
                            profile.caller_keys.iter().cloned().collect(),
                            profile.dirs.keys().cloned().collect(),
                            profile.fixed.keys().cloned().collect(),
                            profile.terminal,
                        ),
                    )
                })
                .collect(),
        )
    }
}
