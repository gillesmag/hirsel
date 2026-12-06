//! The exit statuses each command declares in its grammar entry.
//!
//! A command exits only with a status its entry declares (`docs/spec/cli.md`).
//! `hirsel help --json` renders the declaration, and the CLI refuses, as an
//! internal error, a status the command it ran did not declare.

/// One process exit status a command can declare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i32)]
pub enum Exit {
    /// The request completed.
    Ok = 0,
    /// A definitive negative result, or a registry command's internal failure.
    Negative = 1,
    /// Invalid or stale input, or a usage error.
    Invalid = 2,
    /// A registry refusal; for `data check`, an incomplete check.
    Refused = 3,
    /// The request needs an explicit consent flag (`add --allow`,
    /// `deploy.trusted`, a registry `--yes`); for `data check`, an unresolved
    /// root.
    NeedsFlag = 4,
    /// A registry request to retry; for `data check`, an unavailable schema.
    Transient = 5,
    /// A registry trust failure.
    Trust = 6,
    /// A registry request left pending.
    Pending = 7,
    /// The input file failed verification: a `vendor import` archive that fails
    /// its framing, a bound, a digest, a decode, its inventory or the lock.
    Rejected = 65,
    /// The named input file does not exist.
    Missing = 66,
    /// The installation has no platform host for the launcher to start.
    NoPlatformHost = 74,
    /// A blocked or unresolved request: a busy or unreachable host, a held
    /// store, or a toolchain that cannot be acquired.
    Blocked = 75,
    /// The package or executable is not a Place.
    NotAPlace = 104,
    /// The caller interrupted the request.
    Interrupted = 130,
}

impl Exit {
    pub const fn code(self) -> i32 {
        self as i32
    }
}

/// The statuses every command shares before its own: the four finite exits,
/// or the registry contract's eight.
#[derive(Clone, Copy, Debug)]
pub enum Base {
    Finite,
    Registry,
}

/// A command's declared exit set.
#[derive(Clone, Copy, Debug)]
pub struct Exits {
    pub(crate) base: Base,
    pub(crate) more: &'static [Exit],
    /// The command can also end with the status of a program it runs (a guest,
    /// a release or a store tool), which no declaration can list.
    pub(crate) forwards: bool,
}

impl Exits {
    pub fn codes(&self) -> Vec<i32> {
        let base: &[Exit] = match self.base {
            Base::Finite => &[Exit::Ok, Exit::Negative, Exit::Invalid, Exit::Blocked],
            Base::Registry => &[
                Exit::Ok,
                Exit::Negative,
                Exit::Invalid,
                Exit::Refused,
                Exit::NeedsFlag,
                Exit::Transient,
                Exit::Trust,
                Exit::Pending,
            ],
        };
        let mut codes: Vec<i32> = base.iter().chain(self.more).map(|e| e.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        codes
    }

    pub fn forwards(&self) -> bool {
        self.forwards
    }
}

/// Refuse `code` as the exit of `command` when the command's entry does not
/// declare it. A command that forwards a program's status admits every status.
/// A name the grammar does not know is an unknown command, which exits only
/// [`Exit::Invalid`].
///
/// # Panics
///
/// When the status is undeclared: the CLI broke its own declaration, and the
/// panic is the internal error that names the command and the status.
pub fn admit(command: &str, code: i32) {
    // A request that panicked has already reported its internal error.
    const PANICKED: i32 = 101;
    let declared = code == PANICKED
        || match crate::help_text::find(command) {
            Some(spec) => spec.exits.forwards || spec.exits.codes().contains(&code),
            None => code == Exit::Invalid.code(),
        };
    assert!(
        declared,
        "internal error: `hirsel {command}` exited {code}, which its declared exits omit"
    );
}
