//! `SharedReceive` stamped take/send and keyed TX timestamp draining.
use super::*;
use hirsel_core_net::tcp_options::{
    OPTION_UNSUPPORTED, RECORDING_UNSUPPORTED, RxStampAbi, TxStampAbi,
};
use hirsel_rt_reactor::SharedSentStamped;

/// # Safety
/// Live shared receive, writable Bytes carrier, and writable 16-byte `RxStampAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_take_stamped(
    context: *mut Context,
    shared: u64,
    operand: *mut Buffer,
    stamp_out: *mut RxStampAbi,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files, Bytes carrier, and `RxStampAbi` out slot.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        stamp_out.write(RxStampAbi::encode(None));
        if crate::net::tcp_info::recording_active_for(host_file::files(context), None) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let set = set_of(shared);
        let buffer = (*operand).appendable();
        let room = buffer.capacity.saturating_sub(buffer.len);
        if room == 0 {
            return crate::os_net::error(libc::ENOBUFS);
        }
        let out = std::slice::from_raw_parts_mut(buffer.data.add(buffer.len), room);
        let (taken, stamp) = match set.take_served_stamped(out) {
            Some(pair) => pair,
            None => {
                #[cfg(feature = "sim-world")]
                let sim = set.sim.take(out, true);
                #[cfg(not(feature = "sim-world"))]
                let sim = None;
                match sim {
                    Some(pair) => pair,
                    None => read::take_live_stamped(set, out),
                }
            }
        };
        let finish = |set: &mut Set, key: u64, errno: u32| {
            if let Some(member) = set.members.get_mut(&key) {
                member.done = Some(errno);
            }
            Outcome {
                value: key,
                ..Outcome::default()
            }
        };
        match taken {
            SharedTaken::Empty | SharedTaken::Readable { .. } => {
                set.armed = true;
                crate::os_net::signal(6)
            }
            SharedTaken::Bytes { key, len } => {
                if let Some(credit) = set.members[&key].credit {
                    set.credit(key, credit - len as u64);
                }
                (*operand).len = buffer.len + len;
                stamp_out.write(RxStampAbi::encode(stamp));
                Outcome {
                    value: key,
                    written: len as u64,
                    ..Outcome::default()
                }
            }
            SharedTaken::Ended { key } => finish(set, key, 0),
            SharedTaken::Failed { key, errno } => finish(set, key, (errno as u32).max(1)),
        }
    }
}

/// # Safety
/// Live shared receive, member name, and pinned prefix/tail Bytes carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_send_stamped(
    context: *mut Context,
    shared: u64,
    name: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files and both Bytes carriers.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        if crate::net::tcp_info::recording_active_for(host_file::files(context), None) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let set = set_of(shared);
        let (prefix, tail) = (crate::tls::bytes(&*prefix), crate::tls::bytes(&*tail));
        let Some(writer) = set.writers.get_mut(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        if writer.served.is_some() {
            return match set.send_served_stamped(name, prefix, tail) {
                Answer::Committed(n) => Outcome {
                    value: n,
                    ..Outcome::default()
                },
                Answer::Blocked => {
                    if let Some(writer) = set.writers.get_mut(&name) {
                        writer.blocked = true;
                    }
                    crate::os_net::signal(6)
                }
                Answer::Failed(outcome) => outcome,
            };
        }
        let files = set.files;
        let carrier = writer.carrier;
        #[cfg(feature = "sim-world")]
        if let Some(&sim_id) = (*files).sim_sockets.get(&(carrier & !3)) {
            if (*files).tls_sessions.contains_key(&(carrier & !3)) {
                return other_code(OPTION_UNSUPPORTED);
            }
            return match set.sim.send(sim_id, name, prefix, tail, true) {
                hirsel_rt_kernel::sim_hooks::SimSharedSent::Committed { len, seq } => Outcome {
                    value: len as u64,
                    written: u64::from(seq),
                    ..Outcome::default()
                },
                hirsel_rt_kernel::sim_hooks::SimSharedSent::Blocked => {
                    if let Some(writer) = set.writers.get_mut(&name) {
                        writer.blocked = true;
                    }
                    crate::os_net::signal(6)
                }
                hirsel_rt_kernel::sim_hooks::SimSharedSent::Failed(error) => Outcome {
                    error,
                    ..Outcome::default()
                },
            };
        }
        let Some(source) = source(files, carrier) else {
            return RESET;
        };
        if (*files).tls_sessions.contains_key(&(source & !3)) {
            return other_code(OPTION_UNSUPPORTED);
        }
        match (*files).sockets.shared_send_stamped(source, prefix, tail) {
            SharedSentStamped::Committed { len, seq } => Outcome {
                value: len as u64,
                written: u64::from(seq),
                ..Outcome::default()
            },
            SharedSentStamped::Blocked => {
                writer.blocked = true;
                crate::os_net::signal(6)
            }
            SharedSentStamped::Invalid => other_code(libc::EINVAL as u32),
            SharedSentStamped::Unsupported => other_code(OPTION_UNSUPPORTED),
            SharedSentStamped::Failed(errno) => failed(errno),
        }
    }
}

/// # Safety
/// Live shared receive and writable 24-byte `TxStampAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_tx_stamp(
    context: *mut Context,
    shared: u64,
    out: *mut TxStampAbi,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files and writable `TxStampAbi` out slot.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        if crate::net::tcp_info::recording_active_for(host_file::files(context), None) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let set = set_of(shared);
        if let Some(stamp) = set.tx_stamp_served() {
            out.write(TxStampAbi::encode(stamp));
            return Outcome::default();
        }
        #[cfg(feature = "sim-world")]
        if let Some(stamp) = set.sim.tx_stamp() {
            out.write(TxStampAbi::encode(stamp));
            return Outcome::default();
        }
        match (*set.files).sockets.shared_tx_stamp(set.reactor) {
            Some(stamp) => {
                out.write(TxStampAbi::encode(stamp));
                Outcome::default()
            }
            None => {
                set.armed = true;
                crate::os_net::signal(6)
            }
        }
    }
}

/// # Safety
/// Live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_tx_stamps_dropped(
    context: *mut Context,
    shared: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let set = set_of(shared);
        let mut dropped = (*set.files).sockets.shared_tx_stamps_dropped(set.reactor);
        dropped = dropped.saturating_add(set.tx_stamps_dropped_served());
        #[cfg(feature = "sim-world")]
        {
            dropped = dropped.saturating_add(set.sim.tx_stamps_dropped());
        }
        Outcome {
            value: dropped,
            ..Outcome::default()
        }
    }
}
