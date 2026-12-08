//! TLS-9's two server steps on the OS provider: `TLS_HELLO` reads the
//! ClientHello through rustls's `Acceptor`, keeping the bytes it read, and
//! `TLS_ACCEPT` replays them into the handshake the program resumed with its
//! chain and key.
use super::*;
use crate::{
    os_tls::server,
    tls_server::{AcceptState, HelloRequest, HelloState, TlsAcceptRequest},
};

pub(crate) static HELLO_OPERATIONS: Operations = Operations {
    bind_resolver: None,
    step: hello_step,
    abort: hello_abort,
    adopt_listener,
};

pub(crate) static ACCEPT_OPERATIONS: Operations = Operations {
    bind_resolver: None,
    step: accept_step,
    abort: accept_abort,
    adopt_listener,
};

fn done(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

/// Wait for the socket in one direction, or time out.
unsafe fn wait(n: &mut NetworkRequest, key: u64, write: bool, token: u64) -> Result<Step, Outcome> {
    unsafe {
        let due = DeadlineSite::Provider.query(n.until, token);
        if due == Due::Passed {
            return Err(signal(6));
        }
        let sockets = &mut *n.sockets;
        if let Err(e) = sockets.arm(key, write, token) {
            return Err(error(e.raw_os_error().unwrap_or(libc::EIO)));
        }
        #[expect(clippy::unwrap_used, reason = "arm created the run's poller")]
        hirsel_rt_kernel::tasks::attach_net(n.sockets, sockets.poller().unwrap());
        Ok(Step {
            kind: STEP_PENDING,
            deadline_ns: due.host().unwrap_or(0),
            ..Step::default()
        })
    }
}

unsafe fn hello_step(request: *mut Request, token: u64, first: bool) -> Step {
    unsafe {
        let request = &*request;
        let hello = &mut *request.path.cast_mut().cast::<HelloRequest>();
        let key = request.handle;
        let state = &mut *hello.state.cast::<HelloState>();
        let sockets = &mut *hello.network.sockets;
        if first {
            state.acceptor = Some(rustls::server::Acceptor::default());
        } else {
            sockets.disarm(key, false);
        }
        #[expect(clippy::unwrap_used, reason = "the first step installs the acceptor")]
        let acceptor = state.acceptor.as_mut().unwrap();
        match server::read_hello(acceptor, &mut state.read, sockets.fd(key)) {
            Ok(Some(accepted)) => {
                state.acceptor = None;
                let read = std::mem::take(&mut state.read);
                let out = &mut *hello.name_out;
                let mut name = [0; 253];
                let Some(len) = server::server_name(&accepted, &mut name) else {
                    server::send_alert(sockets.fd(key), &server::INTERNAL_ERROR);
                    return hello_finish(hello, key, crate::net::tls_failure(4, 0));
                };
                ptr::copy_nonoverlapping(name.as_ptr(), out.data, len.min(out.capacity));
                out.len = len.min(out.capacity);
                server::alpn_offers(&accepted, &mut state.offers);
                state.client_hello = Some(read.into_boxed_slice());
                // The Hello keeps the socket's key; no host value is recorded.
                done(Outcome::default())
            }
            Ok(None) => match wait(&mut hello.network, key, false, token) {
                Ok(step) => step,
                Err(outcome) => hello_finish(hello, key, outcome),
            },
            Err(outcome) => hello_finish(hello, key, outcome),
        }
    }
}

unsafe fn hello_finish(hello: &mut HelloRequest, key: u64, outcome: Outcome) -> Step {
    unsafe {
        let state = &mut *hello.state.cast::<HelloState>();
        state.acceptor = None;
        state.read = Vec::new();
        (*hello.network.sockets).release(key);
        state.consumed = true;
    }
    done(outcome)
}

unsafe fn hello_abort(request: *mut Request, _: u64, reason: u8) -> Outcome {
    unsafe {
        let r = &*request;
        let hello = &mut *r.path.cast_mut().cast::<HelloRequest>();
        let reason = signal(if reason == ABORT_CANCEL { 7 } else { 6 });
        hello_finish(hello, r.handle, reason).outcome
    }
}

unsafe fn accept_step(request: *mut Request, token: u64, first: bool) -> Step {
    unsafe {
        let request = &*request;
        let tls = &mut *request.path.cast_mut().cast::<TlsAcceptRequest>();
        let key = request.handle;
        let state = &mut *tls.state.cast::<AcceptState>();
        let sockets = &mut *tls.network.sockets;
        let fd = sockets.fd(key);
        if first {
            // A Hello this provider did not read has no handshake to resume.
            let Some(client_hello) = state.client_hello.take() else {
                return accept_finish(tls, key, crate::net::tls_failure(4, 0));
            };
            let Some(document) = state.key.bytes.clone() else {
                server::send_alert(fd, &server::INTERNAL_ERROR);
                return accept_finish(tls, key, crate::net::tls_failure(8, 0));
            };
            let chain = std::mem::take(&mut state.chain);
            let alpn = std::mem::take(&mut state.alpn);
            let client = state.client.take();
            let mut tickets = Vec::with_capacity(state.tickets.len());
            for (at, secret) in &state.tickets {
                let Some(bytes) = secret.bytes.as_ref().filter(|bytes| bytes.len() == 32) else {
                    server::send_alert(fd, &server::INTERNAL_ERROR);
                    return accept_finish(tls, key, crate::net::tls_failure(8, 0));
                };
                tickets.push((*at, bytes.clone()));
            }
            let designation = state.key_designation;
            let profile = state.profile;
            let cache = crate::os_tls::Cache::run(&*state.run);
            let started = hirsel_rt_kernel::units::off_slot(
                hirsel_rt_kernel::units::HostCall::Bounded,
                move || {
                    server::start(
                        profile,
                        cache,
                        fd,
                        &client_hello,
                        chain,
                        designation,
                        &document[..],
                        alpn,
                        client,
                        tickets,
                    )
                },
            );
            match started {
                Ok(handshake) => state.handshake = Some(handshake),
                Err(outcome) => return accept_finish(tls, key, outcome),
            }
        } else {
            sockets.disarm(key, state.pending_write);
        }
        #[expect(clippy::unwrap_used, reason = "the handshake was installed above")]
        let handshake = state.handshake.as_mut().unwrap();
        match handshake.advance(fd) {
            Ok(Ok(())) => {
                let capacity = match crate::os_tls::Cache::run(&*state.run).settings() {
                    Ok(settings) => settings.committed_ciphertext,
                    Err(outcome) => return accept_finish(tls, key, outcome),
                };
                #[expect(clippy::unwrap_used, reason = "the handshake was installed above")]
                let finished = match state.handshake.take().unwrap().finish(capacity) {
                    Ok(finished) => finished,
                    Err(outcome) => return accept_finish(tls, key, outcome),
                };
                *tls.protocol_out = finished
                    .protocol
                    .and_then(|chosen| tls.index_of(&chosen))
                    .unwrap_or(u64::MAX);
                if state.verified {
                    // The verifier passed this leaf, so it has its one name.
                    let Some((leaf, name)) = finished.client_leaf.and_then(|leaf| {
                        let name = server::client_name(leaf.as_ref())?;
                        Some((leaf, name))
                    }) else {
                        return accept_finish(tls, key, crate::net::tls_failure(0, 1));
                    };
                    tls.deliver_client(
                        name.text().as_bytes(),
                        crate::os_tls::sha256(leaf.as_ref()).as_ref(),
                    );
                }
                if let Err(code) = notsent_lowat(fd) {
                    return accept_finish(tls, key, error(code));
                }
                tls.receipt = finished
                    .stream
                    .peer_evidence()
                    .and_then(crate::tls::negotiation)
                    .unwrap_or_default();
                (*tls.network.tls).insert(key, finished.stream);
                sockets.split(key);
                done(Outcome {
                    value: key,
                    ..Outcome::default()
                })
            }
            Ok(Err(write)) => {
                state.pending_write = write;
                match wait(&mut tls.network, key, write, token) {
                    Ok(step) => step,
                    Err(outcome) => accept_finish(tls, key, outcome),
                }
            }
            Err(outcome) => accept_finish(tls, key, outcome),
        }
    }
}

unsafe fn accept_finish(tls: &mut TlsAcceptRequest, key: u64, outcome: Outcome) -> Step {
    unsafe {
        let state = &mut *tls.state.cast::<AcceptState>();
        drop(state.handshake.take());
        drop(state.client_hello.take());
        (*tls.network.sockets).release(key);
        state.consumed = true;
    }
    done(outcome)
}

unsafe fn accept_abort(request: *mut Request, _: u64, reason: u8) -> Outcome {
    unsafe {
        let r = &*request;
        let tls = &mut *r.path.cast_mut().cast::<TlsAcceptRequest>();
        let reason = signal(if reason == ABORT_CANCEL { 7 } else { 6 });
        accept_finish(tls, r.handle, reason).outcome
    }
}

/// Unsent bytes past which the socket stops reporting writable: one full
/// record. Without it the kernel accepts megabytes the peer has not yet
/// asked for, and a later urgent write queues behind all of them.
const NOTSENT_LOWAT: i32 = 16 * 1024;
/// The option's number: the libc crate names it only for Linux; Apple's
/// `<netinet/tcp.h>` defines it as 0x201.
#[cfg(not(target_vendor = "apple"))]
const TCP_NOTSENT_LOWAT: i32 = libc::TCP_NOTSENT_LOWAT;
#[cfg(target_vendor = "apple")]
const TCP_NOTSENT_LOWAT: i32 = 0x201;

fn notsent_lowat(fd: i32) -> Result<(), i32> {
    // SAFETY: borrowed descriptor and initialized scalar socket option.
    retry(|| unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_TCP,
            TCP_NOTSENT_LOWAT,
            (&NOTSENT_LOWAT as *const i32).cast(),
            size_of::<i32>() as u32,
        ) as isize
    })
    .map(drop)
}
