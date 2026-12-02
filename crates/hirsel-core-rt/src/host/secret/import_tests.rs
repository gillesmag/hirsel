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

/// A secret right the launcher wrote is a grant the program never held: its holder is
/// opaque under the launcher's policy and keeps its label, and no right lies past the last.
#[test]
fn secret_rights_reach_the_run_as_granted_secrets() {
    use hirsel_core_net::secret_rights::{EDGE_KEK, SecretRight, encode, label, pipe};
    use std::{fs::File, io::Write};
    let right = SecretRight {
        label: label(EDGE_KEK, 7),
        policy: "wrap".into(),
        material: Zeroizing::new(vec![9; 32]),
    };
    let (read, write) = pipe().unwrap();
    // This single fixture record fits in one atomic pipe write.
    File::from(write)
        .write_all(&encode(&[right]).unwrap())
        .unwrap();
    let rights = rights::receive(read).unwrap();
    let mut slots = Secrets::default();
    assert_eq!(rights::take(&rights, &mut slots, 0, 1), label(EDGE_KEK, 7));
    let holder = rights::take(&rights, &mut slots, 0, 0);
    let held = &slots.entry(holder).secret;
    assert!(held.origin.opaque());
    assert_eq!(held.policy, SecretPolicy::parse("wrap").unwrap());
    assert_eq!(rights::take(&rights, &mut slots, 1, 0), 0);
}
