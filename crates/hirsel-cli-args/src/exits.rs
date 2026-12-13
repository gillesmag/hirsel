pub use hirsel_envelope::ExitClass;
pub type Exit = ExitClass;

#[derive(Clone, Copy, Debug)]
pub enum Base {
    Finite,
    Registry,
}

#[derive(Clone, Copy, Debug)]
pub struct Exits {
    pub(crate) base: Base,
    pub(crate) more: &'static [ExitClass],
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

pub fn is_registry(command: &str) -> bool {
    crate::help_text::find(command).is_some_and(|spec| matches!(spec.exits.base, Base::Registry))
}

/// Panics if `command` did not declare `code` (and does not forward guest exits).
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
