use super::*;
use hirsel_core_net::SecretPolicy;
use hirsel_core_net::secret_aead::SecretBytes;
use hirsel_core_net::{ImportRefusal, ImportUse};
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::provider::Outcome;
use std::sync::Arc;
use zeroize::Zeroizing;

#[test]
fn media_import_marks_follow_secret_aliases() {
    let stored = Secret::new(
        Origin::root(Made::Sealed(0)),
        SecretPolicy::parse("traffic_import(send)").unwrap(),
        Some(Arc::new(SecretBytes::new(Zeroizing::new(vec![7; 32])))),
        None,
    );
    let opaque = Secret::new(
        Origin::root(Made::Granted(1)),
        SecretPolicy::parse("srtp_import(receive)").unwrap(),
        None,
        None,
    );
    for (secret, want) in [
        (stored, ImportUse::TrafficSend),
        (opaque, ImportUse::SrtpReceive),
    ] {
        let mut slots = Secrets::default();
        let first = slots.register(secret);
        let narrowed = slots.entry(first).secret.clone();
        let second = slots.push(narrowed, None);
        let mut files = host_file::Files::default();
        let mut context = context::new(u64::MAX);
        context.host_files = files.handle().into();
        for (slot, spent) in [(second, false), (first, true)] {
            let query = hirsel_rt_host::secret::import::SecretImport {
                secret: &slots.entry(slot).secret,
                authority: want,
                profile: 0,
                suite: 0,
            };
            // SAFETY: this context pins its files and the designation until delivery.
            unsafe {
                query.issue(
                    &raw mut context,
                    0,
                    || {
                        assert!(!spent, "spent before prepare");
                        Ok::<_, ()>(())
                    },
                    |issued| {
                        let authority = issued.map(|(authority, (), _)| authority);
                        assert_eq!(
                            authority,
                            if spent {
                                Err(ImportRefusal::Spent)
                            } else {
                                Ok(want)
                            }
                        );
                        Outcome::default()
                    },
                );
            }
        }
    }
}
