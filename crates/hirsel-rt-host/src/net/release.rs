use super::*;
use crate::host_file;

/// # Safety
/// Consumes one live socket, directional half or listener carrier exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_socket_drop(context: *mut Context, key: u64) {
    unsafe {
        if crate::udp_net::is_socket(key) {
            crate::udp_net::drop_socket(context, key);
            return;
        }
        if crate::exec_runtime::is_proc(key) {
            crate::exec_runtime::drop_proc(context, key);
            return;
        }
        if shared::is_shared(key) {
            shared::drop_shared(key);
            return;
        }
        let files = host_file::files(context);
        crate::tls_server::decline(context, key);
        let served = served_socket(context, key);
        #[cfg(feature = "record")]
        if let Some(tape) = (*files).net_tape.filter(|_| served.is_none())
            && let Some(answer) = tape.release(context, key)
        {
            if answer.status == 0 && answer.error == IoError::OK {
                let charge = {
                    if answer.value != 0 {
                        (*files).datagrams.remove(&key);
                        (*files).tcp_routes.remove(&(key & !3));
                    }
                    (*files).exec_pipes.remove(&key)
                };
                drop(charge);
            }
            return;
        }
        let charge = { (*files).exec_pipes.remove(&key) };
        drop(charge);
        if let Some(provider) = served {
            // The port queues the Released; its server is readied outside
            // the run's commit section.
            let gone = crate::port::release_socket(&provider, key);
            if key & 3 == 2 {
                (*files).tls_writes.remove(&(key & !3));
            }
            if gone {
                (*files).datagrams.remove(&key);
                (*files).unix_served.remove(&(key & !3));
                (*files).tcp_routes.remove(&(key & !3));
            }
            return;
        }
        (*files).datagrams.remove(&key);
        if key & 3 == 2 {
            (*files).tls_writes.remove(&(key & !3));
        }
        #[cfg(feature = "sim-world")]
        if let Some(&sim_id) = (*files).sim_sockets.get(&(key & !3)) {
            let part = (key & 3) as u8;
            hirsel_rt_kernel::sim_hooks::net_release(sim_id, part);
            if part == 0 {
                (*files).sim_sockets.remove(&(key & !3));
                (*files).tcp_routes.remove(&(key & !3));
                (*files).tls_sessions.remove(&(key & !3));
            }
            return;
        }
        #[cfg(feature = "sim-world")]
        if key & crate::sim_world::SIM_NET_TAG != 0 && hirsel_rt_kernel::sim_hooks::is_active() {
            // Escrow withdrew OLD, or a dormant adoption failed before activation.
            (*files).tcp_routes.remove(&(key & !3));
            return;
        }
        #[cfg(feature = "record")]
        let source = match (*files).net_tape {
            Some(tape) => tape.source(key),
            None => Some(key),
        };
        #[cfg(not(feature = "record"))]
        let source = Some(key);
        if let Some(source) = source {
            if source & 3 == 2
                && let Some(stream) = (*files).tls_sessions.get_mut(&(source & !3))
            {
                stream.shutdown((*files).sockets.fd(source));
            }
            if (*files).sockets.release(source) {
                (*files).tcp_routes.remove(&(key & !3));
                (*files).tls_sessions.remove(&(source & !3));
            }
        } else {
            (*files).tcp_routes.remove(&(key & !3));
        }
    }
}
