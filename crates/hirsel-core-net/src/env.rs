//! Name policy and inert snapshot shared by launch, evaluation and replay.

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct EnvPatterns(Vec<String>);

impl EnvPatterns {
    pub const SYNTAX: &str = "expected --grant 'Env=<pattern>[,<pattern>]'";

    pub fn parse(text: &str) -> Option<Self> {
        Self::from_patterns(text.split(','))
    }

    pub fn from_patterns<'a>(patterns: impl Iterator<Item = &'a str>) -> Option<Self> {
        patterns
            .map(|pattern| {
                let prefix = pattern.strip_suffix('*');
                (pattern == "*" || valid_env_name(prefix.unwrap_or(pattern)))
                    .then(|| pattern.to_owned())
            })
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }

    /// Consume explicit names without interpreting patterns or admitting test-only names.
    pub fn explicit(names: Vec<String>) -> Option<Self> {
        names
            .iter()
            .all(|n| explicit_env_name(n))
            .then_some(Self(names))
    }

    pub fn text(&self) -> String {
        self.0.join(",")
    }

    pub fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    /// Whether a run holding these patterns reads `name`. No pattern covers a reserved
    /// name (`reserved`), so `*` is every name but those.
    pub fn covers(&self, name: &str) -> bool {
        valid_env_name(name)
            && !reserved(name)
            && self.0.iter().any(|pattern| covers(pattern, name))
    }

    pub fn intersect(&self, other: &Self) -> Self {
        // Each nonempty pairwise intersection is one of the input patterns.
        // Collect each such pattern once, even when many pairs produce it.
        let patterns: std::collections::BTreeSet<_> = self
            .0
            .iter()
            .filter(|pattern| other.covers_pattern(pattern))
            .chain(
                other
                    .0
                    .iter()
                    .filter(|pattern| self.covers_pattern(pattern)),
            )
            .collect();
        Self(patterns.into_iter().cloned().collect())
    }

    fn covers_pattern(&self, pattern: &str) -> bool {
        match pattern.strip_suffix('*') {
            Some(prefix) => self.0.iter().any(|p| {
                p.strip_suffix('*')
                    .is_some_and(|parent| prefix.starts_with(parent))
            }),
            None => self.covers(pattern),
        }
    }

    pub fn charge(&self) -> Option<u64> {
        self.0
            .iter()
            .try_fold(0u64, |n, pattern| n.checked_add(24 + pattern.len() as u64))?
            .checked_add(7)
            .map(|n| n & !7)
    }
}

/// Prefixes of the toolchain's own names: `HIRSEL_` names carry its child protocol and
/// operator credentials, and `LISTEN_` names are the activation's.
const TOOLCHAIN_PREFIXES: [&str; 2] = ["HIRSEL_", "LISTEN_"];
/// Prefixes of the names that steer the dynamic loader before any program code runs.
const LOADER_PREFIXES: [&str; 2] = ["LD_", "DYLD_"];

/// The seed `hirsel test --sim` hands a program through `Env`.
pub const TEST_SIM_SEED: &str = "HIRSEL_TEST_SIM_SEED";
/// The replay record `hirsel test --property-corpus` hands a property through `Env`.
pub const TEST_PROPERTY_CORPUS: &str = "HIRSEL_TEST_PROPERTY_CORPUS";

/// The loopback address of the private channel `hirsel dev` hands a development tool.
pub const DEV_READY: &str = "HIRSEL_DEV_READY";
/// The dev session a development tool announces readiness to.
pub const DEV_SESSION: &str = "HIRSEL_DEV_SESSION";
/// The tool generation a development tool announces readiness for.
pub const DEV_GENERATION: &str = "HIRSEL_DEV_GENERATION";
/// The declared input or route a development tool serves.
pub const DEV_INPUT: &str = "HIRSEL_DEV_INPUT";

/// Whether `name` is one of the toolchain's own (a `HIRSEL_` or `LISTEN_` name), which a
/// launcher sets for the one child it starts and never passes on from its own environment.
pub fn toolchain_name(name: &str) -> bool {
    TOOLCHAIN_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Whether no `Env` grant reads `name` (launch.md "Child environments"): the toolchain's
/// own names but the two `hirsel test` and the four `hirsel dev` hand the program, and the
/// loader's.
fn reserved(name: &str) -> bool {
    !matches!(
        name,
        TEST_SIM_SEED | TEST_PROPERTY_CORPUS | DEV_READY | DEV_SESSION | DEV_GENERATION | DEV_INPUT
    ) && (toolchain_name(name) || LOADER_PREFIXES.iter().any(|p| name.starts_with(p)))
}

/// Exact name admitted from an embedding host, including during tests.
fn explicit_env_name(name: &str) -> bool {
    valid_env_name(name) && !toolchain_name(name) && !reserved(name)
}

fn valid_env_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', ',', '*', '\0'])
}

fn covers(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}

/// APP-4: one invocation's reserved `Env` names, each set to a value or explicitly cleared.
/// A launch applies it after inheritance, so a cleared name never carries an unrelated
/// value from the invoker's environment and a set one replaces it. Sorted by name, each
/// name once. Whether the program's `Env` grant covers each name is the launch's check.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReservedEnv(Vec<(String, Option<Vec<u8>>)>);

/// Why a reserved binding was refused before any launch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReservedEnvRefusal {
    /// Empty, or holding `=`, `,`, `*` or NUL.
    Name(String),
    /// A value holding NUL, which no environment can carry.
    Value(String),
    /// Two assignments to one name, even equal ones.
    Conflict(String),
}

impl std::fmt::Display for ReservedEnvRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(name) => write!(f, "invalid reserved Env name {name:?}"),
            Self::Value(name) => write!(f, "reserved Env {name} has a NUL in its value"),
            Self::Conflict(name) => write!(f, "reserved Env {name} is assigned more than once"),
        }
    }
}

impl ReservedEnv {
    pub const EMPTY: Self = Self(Vec::new());

    pub fn new(
        bindings: impl IntoIterator<Item = (String, Option<Vec<u8>>)>,
    ) -> Result<Self, ReservedEnvRefusal> {
        let mut rows: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for (name, value) in bindings {
            if !valid_env_name(&name) {
                return Err(ReservedEnvRefusal::Name(name));
            }
            if value.as_ref().is_some_and(|v| v.contains(&0)) {
                return Err(ReservedEnvRefusal::Value(name));
            }
            match rows.binary_search_by(|(n, _)| n.as_str().cmp(&name)) {
                Ok(_) => return Err(ReservedEnvRefusal::Conflict(name)),
                Err(at) => rows.insert(at, (name, value)),
            }
        }
        Ok(Self(rows))
    }

    /// Each name and its value, `None` when the name is cleared.
    pub fn entries(&self) -> impl Iterator<Item = (&str, Option<&[u8]>)> {
        self.0.iter().map(|(n, v)| (n.as_str(), v.as_deref()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnvSnapshot {
    pub patterns: EnvPatterns,
    /// Sorted by UTF-8 name bytes. Values retain their original OS bytes.
    pub entries: Vec<(String, Vec<u8>)>,
}
