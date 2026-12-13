use std::fmt;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Core {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Core {
    pub const LOCAL: Self = Self::new(0, 0, 0);

    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut number = || {
            let part = parts.next()?;
            let canonical = !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            canonical.then(|| part.parse().ok()).flatten()
        };
        let core = Self::new(number()?, number()?, number()?);
        parts.next().is_none().then_some(core)
    }

    pub fn minimum_base() -> Self {
        static BASE: LazyLock<Core> = LazyLock::new(|| {
            Core::parse(include_str!("../../../docs/spec/package-minimum-base").trim_end())
                .expect("docs/spec/package-minimum-base holds MAJOR.MINOR.PATCH")
        });
        *BASE
    }
}

impl fmt::Display for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirselVersion {
    text: String,
    core: Core,
}

pub const UNRELEASED: &str = "0.0.0-dev";

impl HirselVersion {
    pub fn from_release(release: Option<&str>) -> Option<Self> {
        let text = release
            .map(|value| value.trim().strip_prefix('v').unwrap_or(value.trim()))
            .filter(|value| !value.is_empty())
            .unwrap_or(UNRELEASED);
        let identifiers = |suffix: Option<&str>| {
            suffix.is_none_or(|suffix| {
                suffix.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            })
        };
        let (version, build) = match text.split_once('+') {
            Some((version, build)) => (version, Some(build)),
            None => (text, None),
        };
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (version, None),
        };
        let core = Core::parse(core).filter(|_| identifiers(pre) && identifiers(build))?;
        Some(Self {
            text: text.to_owned(),
            core,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn core(&self) -> Core {
        self.core
    }

    pub fn rolling_channel(&self) -> Option<&'static str> {
        let (_, suffix) = self.text.split_once('-')?;
        ["canary", "nightly"].into_iter().find(|channel| {
            suffix
                .strip_prefix(channel)
                .is_some_and(|rest| rest.starts_with('.'))
        })
    }

    pub fn is_local(&self) -> bool {
        self.core == Core::LOCAL
    }

    pub fn new_package_minimum(&self) -> Core {
        if self.is_local() {
            Core::minimum_base()
        } else {
            self.core
        }
    }

    /// Core `0.0.0` (local build) satisfies every minimum; prerelease suffixes do not affect ordering.
    pub fn satisfies(&self, minimum: Core) -> bool {
        self.is_local() || self.core >= minimum
    }
}

impl fmt::Display for HirselVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

pub fn minimum_remedy() -> String {
    match std::env::var("HIRSEL_COMPILER_SELECTED_BY").as_deref() {
        Ok("default") => "to upgrade, run: hirsel upgrade".into(),
        Ok(source) if source.starts_with("project:") => format!(
            "to upgrade, run: hirsel toolchain pin --update (pin in {})",
            &source["project:".len()..],
        ),
        Ok(source) => format!("this compiler was selected by {source}"),
        Err(_) => "this compiler was selected by direct path".into(),
    }
}

#[cfg(test)]
#[test]
fn minimum_hirsel_satisfaction_table() {
    let minimums = ["0.4.3", "0.4.4", "0.5.0"].map(|m| Core::parse(m).unwrap());
    let table: [(Option<&str>, &str, [bool; 3]); 9] = [
        (Some("v0.4.2-pre"), "0.4.2-pre", [false, false, false]),
        (Some("v0.4.3-pre"), "0.4.3-pre", [true, false, false]),
        (
            Some("v0.4.4-canary.20261130120000.g6b4a164"),
            "0.4.4-canary.20261130120000.g6b4a164",
            [true, true, false],
        ),
        (
            Some("0.4.4-nightly.20261130030000.g6b4a164"),
            "0.4.4-nightly.20261130030000.g6b4a164",
            [true, true, false],
        ),
        (Some("v0.4.4-pre"), "0.4.4-pre", [true, true, false]),
        (Some("1.2.3"), "1.2.3", [true, true, true]),
        (None, "0.0.0-dev", [true, true, true]),
        (Some(" "), "0.0.0-dev", [true, true, true]),
        (Some("v0.0.0-local"), "0.0.0-local", [true, true, true]),
    ];
    for (release, text, expected) in table {
        let version = HirselVersion::from_release(release).unwrap();
        assert_eq!(version.as_str(), text);
        for (minimum, satisfied) in minimums.iter().zip(expected) {
            assert_eq!(
                version.satisfies(*minimum),
                satisfied,
                "{text} against {minimum}"
            );
        }
    }
    for refused in [
        "0.4.3-pre",
        "0.4",
        "0.4.3.1",
        "00.4.3",
        "0.4.03",
        "0.4.4294967296",
        "",
    ] {
        assert_eq!(Core::parse(refused), None, "{refused}");
    }
    assert_eq!(
        Core::parse("4294967295.0.10"),
        Some(Core::new(u32::MAX, 0, 10))
    );
}
