//! The launch request and the policy it pins (EXEC-1 and EXEC-2).
use super::{ArgToken, ExecRules, Form, ProfileRules, valid_key, valid_name};
use hirsel_config_schema::{Config, Limits, exec_v1};
use ring::digest::{Context, SHA256};
use std::collections::BTreeMap;
use std::path::Path;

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

    pub fn load_from(&self, workdir: &Path) -> Result<Policy, String> {
        self.read_from(
            workdir,
            std::fs::File::open(workdir.join(&self.file))
                .and_then(hirsel_config_schema::read_bounded)
                .and_then(|bytes| String::from_utf8(bytes).map_err(std::io::Error::other)),
        )
    }

    /// The policy in `source`: the text of this request's file, or the error
    /// reading it.
    pub fn read_from(
        &self,
        workdir: &Path,
        source: std::io::Result<String>,
    ) -> Result<Policy, String> {
        let source = source.map_err(|error| {
            self.policy_refusal(workdir, format_args!("could not read: {error}"))
        })?;
        Policy::parse(&source, &self.names).map_err(|reason| self.policy_refusal(workdir, reason))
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
    pub image: String,
    pub pin: [u8; 32],
    pub argv0: String,
    pub forms: Vec<Form>,
    pub fixed: BTreeMap<String, String>,
    pub caller_keys: Vec<String>,
    pub dirs: BTreeMap<String, String>,
    pub terminal: bool,
}

fn ascii_hex(s: &str) -> Option<[u8; 32]> {
    let mut bytes = [0u8; 32];
    if s.len() != 64
        || !s
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    for (at, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

impl Profile {
    fn parse(raw: exec_v1::Profile) -> Result<Self, &'static str> {
        let absolute = |path: &str| Path::new(path).is_absolute() && !path.as_bytes().contains(&0);
        if !absolute(&raw.image) {
            return Err("image path must be absolute and contain no NUL");
        }
        if raw.dirs.is_empty()
            || raw
                .dirs
                .iter()
                .any(|(label, dir)| !valid_name(label) || !absolute(dir))
        {
            return Err("cwd labels must name absolute paths without NUL");
        }
        if raw.argv0.as_bytes().contains(&0) {
            return Err("argv0 contains NUL");
        }
        let pin = ascii_hex(&raw.sha256).ok_or("sha256 must be 64 lowercase hex digits")?;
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
                return Err("invalid environment key");
            }
            match value {
                exec_v1::EnvValue::Caller => caller_keys.push(key),
                exec_v1::EnvValue::Fixed(value) => {
                    if value.as_bytes().contains(&0) {
                        return Err("NUL in environment value");
                    }
                    fixed.insert(key, value);
                }
            }
        }
        caller_keys.sort_unstable();
        Ok(Self {
            image: raw.image,
            pin,
            argv0: raw.argv0,
            forms,
            fixed,
            caller_keys,
            dirs: raw.dirs.into_iter().collect(),
            terminal: raw.terminal,
        })
    }

    fn encode(&self, digest: &mut Context) -> Option<()> {
        text(digest, self.image.as_bytes())?;
        digest.update(&self.pin);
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
        map(digest, &self.dirs)?;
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
    pub digest: [u8; 32],
}

impl Policy {
    fn parse(source: &str, names: &[String]) -> Result<Self, String> {
        let policy = exec_v1::Policy::read(source.as_bytes(), Limits::default())
            .map_err(|error| format!("Exec[{}]: {error}", names.join(",")))?;
        let mut profiles = BTreeMap::new();
        for (name, raw) in policy.profiles {
            let profile = Profile::parse(raw).map_err(|why| format!("Exec[{name:?}]: {why}"))?;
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
        let digest = digest.finish().as_ref().try_into().unwrap();
        Ok(Self { profiles, digest })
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
