//! TLS agreement constructors consume a share only after admitting both charges.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{
    schedule::{Schedule, admit, before_issue, owned, refusal, track, track_as},
    take,
};
use crate::secret::{agreement, key_share::Share};
use hirsel_core_net::{
    packet_epoch::{IssueError, SCHEDULE_CHARGE, tls_suite, tls13_labels, traffic_profile},
    packet_schedule,
    tls_kdf::{Side, Tls13Handshake, TlsHash, dtls12::Dtls12Keys},
};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome},
};
use std::sync::Arc;
use zeroize::Zeroizing;

const REGISTRY_CHARGE: u64 = 48;

/// # Safety
/// The running context owns the share and pins the public byte operands.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_tls13(
    context: *mut Context,
    profile: u64,
    suite: u64,
    side: u64,
    share: u64,
    peer: *const Buffer,
    hello_hash: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        tls13(
            context, profile, suite, side, share, peer, hello_hash, None, site,
        )
    }
}

/// # Safety
/// The checked caller lends the EarlySecret and both byte carriers and transfers the share.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_handshake_psk(
    context: *mut Context,
    profile: u64,
    suite: u64,
    side: u64,
    share: u64,
    peer: *const Buffer,
    hello_hash: *const Buffer,
    early: u64,
    site: u64,
) -> Outcome {
    let early = unsafe { crate::secret::resolve(context, early) };
    unsafe {
        tls13(
            context,
            profile,
            suite,
            side,
            share,
            peer,
            hello_hash,
            Some(early),
            site,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn tls13(
    context: *mut Context,
    profile: u64,
    suite: u64,
    side: u64,
    share: u64,
    peer: *const Buffer,
    hello_hash: *const Buffer,
    early: Option<crate::secret::Secret>,
    site: u64,
) -> Outcome {
    // SAFETY: the checked caller owns the share and lends both operands.
    unsafe { hirsel_rt_kernel::process::deny_describe_capability(context) };
    let (peer, hello_hash) =
        unsafe { (crate::tls::bytes(&*peer), crate::tls::bytes(&*hello_hash)) };
    let Some((format, algorithm)) = traffic_profile(profile, suite) else {
        return before_issue(IssueError::Invalid);
    };
    let Some(labels) = tls13_labels(format) else {
        return before_issue(IssueError::Invalid);
    };
    let hash = TlsHash::for_aead(algorithm);
    if hello_hash.len() != hash.output_len() {
        return before_issue(IssueError::Invalid);
    }
    if early.as_ref().is_some_and(|e| {
        profile == 1
            || !e.policy.uses().permits(hirsel_core_net::SecretUse::KDF)
            || e.bytes
                .as_ref()
                .is_some_and(|b| b.len() != hash.output_len())
    }) {
        return before_issue(IssueError::Invalid);
    }
    let kind = [
        if early.is_some() { 3 } else { 0 },
        profile as u8,
        suite as u8,
    ];
    let fields = [kind.as_slice(), hello_hash];
    #[cfg(feature = "record")]
    let mut designation = Vec::new();
    #[cfg(feature = "record")]
    let psk_fields;
    #[cfg(feature = "record")]
    let fields = if let Some(early) = &early {
        early.origin.put(&mut designation);
        psk_fields = [fields[0], fields[1], &designation];
        &psk_fields[..]
    } else {
        &fields[..]
    };
    #[cfg(not(feature = "record"))]
    let fields = &fields[..];
    let request = Constructor {
        capture_psk: early.is_some(),
        psk_opaque: early.as_ref().is_some_and(|e| e.origin.opaque()),
        context,
        side,
        share,
        peer,
        site,
    };
    // SAFETY: the call pins the public inputs and owns its KeyShare.
    unsafe {
        request.issue([profile as u8, suite as u8], fields, |side, shared| {
            let handshake = shared.and_then(|shared| match &early {
                Some(e) => Tls13Handshake::with_early(
                    hash,
                    labels,
                    shared,
                    hello_hash,
                    e.bytes.as_deref()?,
                ),
                None => Tls13Handshake::new(hash, labels, shared, hello_hash),
            });
            packet_schedule::Schedule::tls13(format, algorithm, side, handshake)
        })
    }
}

/// # Safety
/// The running task lends the public carriers and transfers the KeyShare on issue.
/// A null session_hash encodes None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_dtls12(
    context: *mut Context,
    suite: u64,
    side: u64,
    epoch: u16,
    share: u64,
    peer: *const Buffer,
    client: *const Buffer,
    server: *const Buffer,
    session_hash: *const Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: the checked caller pins the shared byte carriers and owns the share.
    unsafe { hirsel_rt_kernel::process::deny_describe_capability(context) };
    let Some(algorithm) = tls_suite(suite) else {
        return before_issue(IssueError::Invalid);
    };
    let bytes = |carrier: *const Buffer| unsafe { crate::tls::bytes(&*carrier) };
    let (Ok(client), Ok(server)) = (
        <&[u8; 32]>::try_from(bytes(client)),
        <&[u8; 32]>::try_from(bytes(server)),
    ) else {
        return before_issue(IssueError::Invalid);
    };
    let session = (!session_hash.is_null()).then(|| bytes(session_hash));
    if session.is_some_and(|bytes| bytes.len() != TlsHash::for_aead(algorithm).output_len()) {
        return before_issue(IssueError::Invalid);
    }
    let request = Constructor {
        psk_opaque: false,
        capture_psk: false,
        context,
        side,
        share,
        peer: bytes(peer),
        site,
    };
    let fields = [[1, suite as u8], epoch.to_le_bytes()];
    // SAFETY: the constructor pins the input carriers and uniquely owns its share.
    unsafe {
        request.issue(
            [4, suite as u8],
            &[
                &fields[0],
                &fields[1],
                client,
                server,
                session.unwrap_or(&[]),
            ],
            |side, shared| {
                let keys = shared.and_then(|shared| {
                    Dtls12Keys::new(algorithm, shared, *client, *server, session)
                });
                packet_schedule::Schedule::dtls12(epoch, algorithm, side, keys)
            },
        )
    }
}

struct Constructor<'a> {
    capture_psk: bool,
    psk_opaque: bool,
    context: *mut Context,
    side: u64,
    share: u64,
    peer: &'a [u8],
    site: u64,
}

impl Constructor<'_> {
    /// # Safety
    /// The caller pins the public inputs and owns the share. Pre-issue failures
    /// return the holder. The registry ticket stays live through the verdict.
    unsafe fn issue(
        self,
        profile: [u8; 2],
        fields: &[&[u8]],
        make: impl FnOnce(Side, Option<&[u8; 32]>) -> packet_schedule::Schedule<super::schedule::Paid>,
    ) -> Outcome {
        let Self {
            capture_psk,
            psk_opaque,
            context,
            side,
            share,
            peer,
            site,
        } = self;
        let requested = SCHEDULE_CHARGE + REGISTRY_CHARGE;
        let mut schedule_charge = match admit(unsafe { &*context }, requested) {
            Ok(charge) => charge,
            Err(available) => {
                return before_issue(IssueError::Capacity {
                    requested,
                    available,
                });
            }
        };
        let registry_charge = track_as(
            unsafe { &*context },
            schedule_charge.partition(REGISTRY_CHARGE),
            crate::media::AGREEMENT_ENTRY,
        );
        let Share {
            mut key,
            ticket,
            origin,
            charge,
            tape,
            ..
        } = unsafe { take::<Share>(share) };
        #[cfg(feature = "record")]
        let origin = tape.arrival().map_or(origin, |ordinal| (2, ordinal));
        #[cfg(not(feature = "record"))]
        let _ = tape;
        let mut registry_charge = Some(registry_charge);
        let opaque = origin.0 != 0;
        let canonical = {
            #[cfg(feature = "record")]
            {
                let mut bytes = vec![side as u8, origin.0];
                bytes.extend_from_slice(&origin.1.to_le_bytes());
                for field in fields.iter().copied().chain(std::iter::once(peer)) {
                    bytes.extend_from_slice(&(field.len() as u64).to_le_bytes());
                    bytes.extend_from_slice(field);
                }
                bytes
            }
            #[cfg(not(feature = "record"))]
            {
                let _ = fields;
                []
            }
        };
        let side_wire = side as u8;
        let side = if side == 0 {
            Side::Client
        } else {
            Side::Server
        };
        // SAFETY: the call pins the public arguments, ticket, and exclusive share through issue.
        let (answer, mut shared) = unsafe {
            agreement::decide(
                context,
                &canonical,
                Some(side),
                ticket.get(),
                &mut registry_charge,
                || key.take().and_then(|key| key.agree(peer)),
                site,
            )
        };
        retire(ticket, registry_charge, charge);
        if answer.status != 0 || answer.error != IoError::OK {
            return answer;
        }
        match answer.value {
            agreement::INVALID => return refusal(IssueError::Invalid),
            agreement::ISSUED => return refusal(IssueError::Issued),
            agreement::ACCEPTED => {}
            _ => super::corrupt(b"AgreementVerdict"),
        }
        // On virtual replay the registry is skipped, and only the agreement and
        // its deterministic derivations run again.
        if let Some(key) = key {
            shared = key.agree(peer);
            if shared.is_none() {
                return refusal(IssueError::Invalid);
            }
        }
        let mut schedule = Schedule::new(
            make(side, shared.as_deref()),
            answer.written,
            opaque || capture_psk,
            track(unsafe { &*context }, schedule_charge),
            profile,
            side_wire,
        );
        schedule.resumption_opaque = opaque || psk_opaque;
        owned(schedule)
    }
}

/// `secret.agree`. The share is consumed on every result. A refused `uses`,
/// the work and the admission of the Secret and its registry entry come
/// before issue. The registry then reserves the agreed value for both sides
/// (TLS-8), so no schedule can hold it while the Secret's entry lives.
///
/// # Safety
/// The running context owns the share and pins both public operands.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_agree(
    context: *mut Context,
    share: u64,
    peer: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    use crate::secret::{
        Made, Origin,
        key::{KEY_DENIED, KEY_INVALID, key_capacity, key_error},
        store_sealed,
    };
    use hirsel_core_net::{SecretGrant, SecretPolicy, secret_aead::SecretBytes};
    // SAFETY: the checked caller owns the share and lends both operands.
    unsafe { hirsel_rt_kernel::process::deny_describe_capability(context) };
    let held = unsafe { take::<Share>(share) };
    let (peer, uses) = unsafe { (crate::tls::bytes(&*peer), crate::tls::bytes(&*uses)) };
    let Some(policy) = std::str::from_utf8(uses)
        .ok()
        .and_then(SecretPolicy::agreed)
    else {
        return key_error(KEY_INVALID);
    };
    #[cfg(feature = "record")]
    let group = held.group;
    // Only a replay holds a share without its key.
    #[cfg(not(feature = "record"))]
    let Some(group) = held.key.as_ref().map(|key| key.group()) else {
        return key_error(KEY_INVALID);
    };
    if !unsafe { hirsel_rt_kernel::steps::take_work(context, group.agree_work(), &[0], site) } {
        return Outcome::CANCELLED;
    }
    #[expect(clippy::unwrap_used, reason = "0 + 32 + 39 is far below u64::MAX")]
    let size = SecretGrant::logical_size(0, 32).unwrap();
    let requested = size + REGISTRY_CHARGE;
    let mut charge = match admit(unsafe { &*context }, requested) {
        Ok(charge) => charge,
        Err(available) => return key_capacity(requested as usize, available as usize),
    };
    let registry_charge = track_as(
        unsafe { &*context },
        charge.partition(REGISTRY_CHARGE),
        crate::media::AGREEMENT_ENTRY,
    );
    let Share {
        mut key,
        ticket,
        origin,
        charge: share_charge,
        tape,
        ..
    } = held;
    #[cfg(feature = "record")]
    let origin = tape.arrival().map_or(origin, |ordinal| (2, ordinal));
    #[cfg(not(feature = "record"))]
    let _ = tape;
    let mut registry_charge = Some(registry_charge);
    let opaque = origin.0 != 0;
    let canonical = {
        #[cfg(feature = "record")]
        {
            let mut bytes = vec![2, origin.0];
            bytes.extend_from_slice(&origin.1.to_le_bytes());
            let text = policy.text();
            let fields: [&[u8]; 3] = [&[2, group as u8], text.as_bytes(), peer];
            for field in fields {
                bytes.extend_from_slice(&(field.len() as u64).to_le_bytes());
                bytes.extend_from_slice(field);
            }
            bytes
        }
        #[cfg(not(feature = "record"))]
        []
    };
    // SAFETY: the call pins the public arguments, ticket, and exclusive share through issue.
    let (answer, mut shared) = unsafe {
        agreement::decide(
            context,
            &canonical,
            None,
            ticket.get(),
            &mut registry_charge,
            || key.take().and_then(|key| key.agree(peer)),
            site,
        )
    };
    retire(ticket, registry_charge, share_charge);
    if answer.status != 0 || answer.error != IoError::OK {
        return answer;
    }
    match answer.value {
        agreement::INVALID => return key_error(KEY_INVALID),
        agreement::ISSUED => return key_error(KEY_DENIED),
        agreement::ACCEPTED => {}
        _ => super::corrupt(b"AgreementVerdict"),
    }
    // A virtual share agrees again on replay, as `sign_key` generates again.
    if let Some(key) = key {
        shared = key.agree(peer);
        if shared.is_none() {
            return key_error(KEY_INVALID);
        }
    }
    let bytes = shared.map(|shared| Arc::new(SecretBytes::new(Zeroizing::new(shared.to_vec()))));
    // A virtual share's value is the program's to compute: a seal, as a
    // virtual `sign_key` is. A host or arrived share's never is.
    let origin = opaque.then(|| Origin::here(Made::Agreed(answer.written)));
    unsafe { store_sealed(context, policy, bytes, charge, origin) }
}

/// After the verdict, in both modes: refund a registry charge no entry
/// admitted, then drop the share's ticket, whose retirement is a take point,
/// then the share's charge, as a share's own drop does: a charge its owner
/// adopted is released by a counted `refund` take at that take point.
fn retire(
    ticket: crate::secret::key_share::RegistryTicket,
    unused: Option<crate::media::Payment>,
    share: Option<crate::media::Payment>,
) {
    if let Some(unused) = unused {
        unused.refund();
    }
    drop(ticket);
    drop(share);
}
