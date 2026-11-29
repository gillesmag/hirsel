use crate::{host_file, secret::Secret};
use hirsel_core_net::{ImportRefusal, ImportSpend, ImportUse, SecretPolicy, Spending};
use hirsel_rt_kernel::{Context, provider::Outcome};
use zeroize::Zeroizing;

/// All aliases share this mark. Only an issued live import can inspect or spend it.
pub(crate) struct ImportMark(ImportSpend);

impl ImportMark {
    pub(crate) fn new(policy: &SecretPolicy, bytes: Option<Zeroizing<Vec<u8>>>) -> Option<Self> {
        ImportSpend::new(policy, bytes).map(Self)
    }
}

pub(crate) struct SecretImport<'a> {
    pub(crate) secret: &'a Secret,
    pub(crate) authority: ImportUse,
    pub(crate) profile: u64,
    pub(crate) suite: u64,
}

impl<'a> SecretImport<'a> {
    /// # Safety
    /// The context pins the host files and designation through synchronous delivery.
    #[inline]
    pub(crate) unsafe fn issue<T, E>(
        self,
        context: *mut Context,
        site: u64,
        mut prepare: impl FnMut() -> Result<T, E>,
        mut deliver: impl FnMut(Result<(ImportUse, T, Spending<'a>), ImportRefusal<E>>) -> Outcome,
    ) -> Outcome {
        let mut execute = || {
            let issued = self
                .secret
                .import
                .as_ref()
                .ok_or(ImportRefusal::Denied)
                .and_then(|mark| mark.0.issue(self.authority.kind(), &mut prepare));
            deliver(issued)
        };
        #[cfg(feature = "record")]
        if unsafe { (*host_file::files(context)).secret_mac_tape.is_some() } {
            use crate::host_input::capture::{self, Delivery};
            use hirsel_core_net::ImportKind;
            let operation = match self.authority.kind() {
                ImportKind::Traffic => 2,
                ImportKind::Srtp => 16,
                ImportKind::Sframe => 20,
            };
            let mut designation = Vec::new();
            self.secret.origin.put(&mut designation);
            let policy = self.secret.policy.text();
            let args = capture::arguments(
                operation,
                0,
                &[
                    &designation,
                    &self.profile.to_le_bytes(),
                    &self.suite.to_le_bytes(),
                    policy.as_bytes(),
                ],
            );
            let mut output = hirsel_rt_kernel::provider::Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            };
            // SAFETY: this operation is synchronous and pins its closure and operands.
            return unsafe {
                capture::issue(
                    context,
                    operation,
                    args,
                    Delivery::Import {
                        send_key: matches!(
                            self.authority,
                            ImportUse::Sframe(hirsel_core_net::SframeDirection::Send { .. })
                        ),
                    },
                    &mut output,
                    |_| execute(),
                    site,
                )
            };
        }
        let _ = (context, site, self.profile, self.suite);
        execute()
    }
}
