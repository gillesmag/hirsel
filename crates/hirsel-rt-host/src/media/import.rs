//! Import a traffic direction, an SRTP master or an SFrame base key from Secret storage.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::schedule::{Schedule, admit, before_issue, owned, refusal, track, track_as};
use crate::{host_file, secret};
use hirsel_core_net::{
    ImportKind, ImportRefusal, ImportUse, SframeDirection,
    packet_epoch::{IssueError, SCHEDULE_CHARGE},
    packet_schedule::ImportProfile,
    packet_sframe::REGISTRY_CHARGE,
    srtp_cipher::SrtpProfile,
};
use hirsel_rt_kernel::{
    Context,
    provider::{IoError, Outcome},
};

/// # Safety
/// The context is running and the Secret designation moves to this call.
/// A before-issue refusal returns its holder to the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_import_traffic(
    context: *mut Context,
    profile: u64,
    suite: u64,
    key: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded from the checked Secret move.
    unsafe { import(context, ImportKind::Traffic, profile, suite, key, site) }
}

/// # Safety
/// The running context takes custody of a checked Secret designation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_import_srtp(
    context: *mut Context,
    profile: u64,
    key: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded from the checked Secret move.
    unsafe { import(context, ImportKind::Srtp, profile, 0, key, site) }
}

/// # Safety
/// The running context takes custody of a checked Secret designation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_import_sframe(
    context: *mut Context,
    suite: u64,
    key: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded from the checked Secret move.
    unsafe { import(context, ImportKind::Sframe, 0, suite, key, site) }
}

unsafe fn import(
    context: *mut Context,
    kind: ImportKind,
    profile: u64,
    suite: u64,
    key: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the source owns one live holder and passes it exclusively.
    unsafe { hirsel_rt_kernel::process::deny_describe_capability(context) };
    let import = unsafe { secret::resolve(context, key) };
    let Some(authority) = import
        .policy
        .import()
        .filter(|authority| authority.kind() == kind)
    else {
        return Outcome {
            error: IoError { tag: 1, code: 1 },
            ..Outcome::default()
        };
    };
    let send_key = authority.reserves_sender();
    let prepare = || {
        let shape = ImportProfile::from_case(kind, profile, suite).ok_or(IssueError::Invalid)?;
        let requested = SCHEDULE_CHARGE + if send_key { REGISTRY_CHARGE } else { 0 };
        // SAFETY: the context is running during admission.
        let mut charge =
            admit(unsafe { &*context }, requested).map_err(|available| IssueError::Capacity {
                requested,
                available,
            })?;
        let entry = send_key.then(|| charge.partition(REGISTRY_CHARGE));
        Ok((shape, charge, entry))
    };
    let mut schedule = None;
    let mut ran_live = false;
    let mut consumed = false;
    let deliver = |issued: Result<_, ImportRefusal<IssueError>>| {
        ran_live = true;
        let (authority, (shape, charge, entry), spending): (
            _,
            (ImportProfile, _, _),
            hirsel_core_net::Spending<'_>,
        ) = match issued {
            Ok(prepared) => prepared,
            Err(ImportRefusal::Denied) => {
                return Outcome {
                    error: IoError { tag: 1, code: 1 },
                    ..Outcome::default()
                };
            }
            Err(ImportRefusal::Spent) => return before_issue(IssueError::Spent),
            Err(ImportRefusal::BeforeIssue(error)) => return before_issue(error),
        };
        // The spent mark committed: the caller's holder is consumed once the
        // query returns, where a replay drops it too, as the drop is a take point.
        consumed = true;
        spending.bytes(|bytes| {
            let Some(bytes) = bytes else {
                return refusal(IssueError::Invalid);
            };
            let Ok(state) = shape.import(authority, Some(bytes)) else {
                return refusal(IssueError::Invalid);
            };
            if let Some(entry) = entry {
                // SAFETY: the context is running; the entry lasts for the run.
                let paid = track_as(unsafe { &*context }, entry, super::REGISTRY_ENTRY);
                let registry = unsafe {
                    &super::run_state((*host_file::files(context)).registry.run_grants()).send_keys
                };
                if registry.register(bytes, paid).is_err() {
                    return refusal(IssueError::Spent);
                }
            }
            schedule = Some((state, charge));
            Outcome::default()
        })
    };
    let query = crate::secret::import::SecretImport {
        secret: &import,
        authority,
        profile,
        suite,
    };
    // SAFETY: the caller pins the context and designation through this synchronous query.
    let answer = unsafe { query.issue(context, site, prepare, deliver) };
    if consumed {
        // SAFETY: the committed import consumed this holder.
        unsafe { secret::hirsel_core_secret_drop(context, key) };
    }
    if answer.status != 0 || answer.error != IoError::OK {
        if !ran_live && answer.status == 0 && answer.error.code == 0 {
            // SAFETY: the recorded refusal consumed this holder.
            unsafe { secret::hirsel_core_secret_drop(context, key) };
            #[cfg(feature = "record")]
            if answer.error == refusal(IssueError::Spent).error {
                // The duplicate send-key registration tracked its charge before refunding it.
                let _ = crate::recording::next_made();
            }
        }
        return answer;
    }
    let (state, charge) = schedule.unwrap_or_else(|| {
        // Replay applies the recorded admission without reading the alias-shared mark.
        // The tape says the import succeeded, so a refusal here contradicts it.
        let Ok((shape, charge, entry)) = prepare() else {
            super::corrupt(b"ImportAdmission")
        };
        // SAFETY: the successful recorded import consumed this holder.
        unsafe { secret::hirsel_core_secret_drop(context, key) };
        if let Some(entry) = entry {
            let paid = track_as(unsafe { &*context }, entry, super::REGISTRY_ENTRY);
            unsafe { super::run_state((*host_file::files(context)).registry.run_grants()) }
                .send_keys
                .replayed(paid);
        }
        let Ok(state) = shape.import(authority, None) else {
            super::corrupt(b"ImportAdmission")
        };
        (state, charge)
    });
    let origin = answer.value;
    // SAFETY: this call still owns the admitted charge, tied to its running context.
    let charge = track(unsafe { &*context }, charge);
    let profile = match kind {
        ImportKind::Traffic
            if matches!(
                authority,
                ImportUse::QuicEarlySend | ImportUse::QuicEarlyReceive
            ) =>
        {
            [8, suite as u8]
        }
        ImportKind::Traffic => [profile as u8, suite as u8],
        ImportKind::Srtp => [5, profile as u8],
        ImportKind::Sframe => [7, 0],
    };
    let side = match authority {
        ImportUse::QuicEarlySend
        | ImportUse::TrafficSend
        | ImportUse::SrtpSend
        | ImportUse::Sframe(SframeDirection::Send { .. }) => 2,
        _ => 3,
    };
    owned(Schedule::new(state, origin, true, charge, profile, side))
}

/// # Safety
/// The running context holds an exclusive loan of a live schedule.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_srtp(
    context: *mut Context,
    parent: u64,
    profile: u64,
    site: u64,
) -> Outcome {
    let Some(selected) = SrtpProfile::from_case(profile) else {
        return refusal(IssueError::Invalid);
    };
    // SAFETY: the checked caller lends its schedule exclusively.
    let parent = unsafe { super::loan_mut::<Schedule>(parent) };
    if let Err(error) = parent.state.check_srtp() {
        return refusal(error);
    }
    let charge = match admit(unsafe { &*context }, SCHEDULE_CHARGE) {
        Ok(charge) => charge,
        Err(available) => {
            return refusal(IssueError::Capacity {
                requested: SCHEDULE_CHARGE,
                available,
            });
        }
    };
    // SAFETY: the running context pins the parent and profile through delivery.
    let origin = match unsafe {
        super::issue_child(context, parent.origin, 1, &[profile.to_le_bytes()], site)
    } {
        Ok(origin) => origin,
        Err(outcome) => return outcome,
    };
    let state = parent.state.srtp(selected);
    owned(Schedule::new(
        state,
        origin,
        true,
        track(unsafe { &*context }, charge),
        [5, profile as u8],
        #[cfg(feature = "record")]
        parent.side,
        #[cfg(not(feature = "record"))]
        0,
    ))
}
