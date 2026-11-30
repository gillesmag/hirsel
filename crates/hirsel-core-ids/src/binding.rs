//! PACK-17 registration kinds and their checked operations.

/// Wire tags for registration rows and their checked operation families.
macro_rules! registration_kinds {
    ($($kind:ident = $kind_tag:literal { $($op:ident = $op_tag:literal),+ }),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u32)]
        pub enum RegistrationKind { $($kind = $kind_tag),+ }

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u32)]
        pub enum BindingOperation { $($($op = $op_tag),+),+ }

        impl RegistrationKind {
            pub const ALL: &[Self] = &[$(Self::$kind),+];

            pub fn operations(self) -> &'static [BindingOperation] {
                match self {
                    $(Self::$kind => &[$(BindingOperation::$op),+]),+
                }
            }
        }

        impl BindingOperation {
            pub fn kind(self) -> RegistrationKind {
                match self {
                    $($(Self::$op)|+ => RegistrationKind::$kind),+
                }
            }

            pub fn from_word(word: u32) -> Option<Self> {
                match word {
                    $($($op_tag => Some(Self::$op),)+)+
                    _ => None,
                }
            }
        }
    };
}

registration_kinds! {
    Compute = 0 { Compute = 0 },
    Granted = 1 { Granted = 1 },
    Transact = 2 {
        TransactLocal = 2, TransactServe = 5, TransactResume = 6,
        TransactTrigger = 7, TransactAttempt = 8
    },
    Query = 3 { Query = 3 },
    FencedAttempt = 4 { FencedAttempt = 4 },
}

impl BindingOperation {
    pub fn waits(self) -> bool {
        matches!(self, Self::Granted | Self::Query)
    }

    pub fn symbol(self) -> crate::native_import::Symbol {
        use crate::native_import::*;
        match self {
            Self::Compute => hirsel_core_runner_compute,
            Self::Granted => hirsel_core_runner_granted,
            Self::TransactLocal => hirsel_core_runner_transact_local,
            Self::TransactServe => hirsel_core_runner_transact_serve,
            Self::TransactResume => hirsel_core_runner_transact_resume,
            Self::TransactTrigger => hirsel_core_runner_transact_trigger,
            Self::TransactAttempt => hirsel_core_runner_transact_attempt,
            Self::Query => hirsel_core_runner_query,
            Self::FencedAttempt => hirsel_core_runner_fenced_attempt,
        }
    }
}
