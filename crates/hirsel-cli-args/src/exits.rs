//! The exit statuses each command declares in its grammar entry.
//!
//! A command exits only with a status its entry declares (`docs/spec/cli.md`).
//! `hirsel help --json` renders the declaration, and the CLI refuses, as an
//! internal error, a status the command it ran did not declare.

pub use hirsel_envelope::ExitClass;
/// Alias kept for ergonomics in command grammar tables; identical to [`ExitClass`].
pub type Exit = ExitClass;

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
    pub(crate) more: &'static [ExitClass],
    /// The command can also end with the status of a program it runs (a guest,
    /// a release or a store tool), which no declaration can list.
    pub(crate) forwards: bool,
}

impl Exits {
    pub fn codes(&self) -> Vec<i32> {
        let base: &[ExitClass] = match self.base {
            Base::Finite => &[
                ExitClass::Ok,
                ExitClass::Negative,
                ExitClass::Invalid,
                ExitClass::Blocked,
            ],
            Base::Registry => &[
                ExitClass::Ok,
                ExitClass::Negative,
                ExitClass::Invalid,
                ExitClass::Refused,
                ExitClass::NeedsFlag,
                ExitClass::Transient,
                ExitClass::Trust,
                ExitClass::Pending,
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

/// Whether `command` declares the registry exit contract (`Base::Registry`, exits `0..=7`).
pub fn is_registry(command: &str) -> bool {
    crate::help_text::find(command).is_some_and(|spec| matches!(spec.exits.base, Base::Registry))
}

/// Refuse `code` as the exit of `command` when the command's entry does not
/// declare it. A command that forwards a program's status admits every status.
/// A name the grammar does not know is an unknown command, which exits only
/// [`ExitClass::Invalid`].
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
            None => code == ExitClass::Invalid.code(),
        };
    assert!(
        declared,
        "internal error: `hirsel {command}` exited {code}, which its declared exits omit"
    );
}
