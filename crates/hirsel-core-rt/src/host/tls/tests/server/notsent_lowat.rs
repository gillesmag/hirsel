//! `tls.accept` never silently overwrites `TCP_NOTSENT_LOWAT`.
use super::*;
use hirsel_core_net::tcp_options::{TcpOptions, TcpOptionsAbi};

#[cfg(not(target_vendor = "apple"))]
const TCP_NOTSENT_LOWAT: i32 = libc::TCP_NOTSENT_LOWAT;
#[cfg(target_vendor = "apple")]
const TCP_NOTSENT_LOWAT: i32 = 0x201;

fn get_notsent_lowat(fd: i32) -> u32 {
    let mut value = 0i32;
    let mut len = size_of::<i32>() as libc::socklen_t;
    // SAFETY: live descriptor and writable int output.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::IPPROTO_TCP,
            TCP_NOTSENT_LOWAT,
            (&raw mut value).cast(),
            &mut len,
        )
    };
    assert_eq!(rc, 0, "getsockopt(TCP_NOTSENT_LOWAT) failed");
    let raw = value as u32;
    if raw == u32::MAX { 0 } else { raw }
}

#[test]
fn p3_s1_tls_accept_leaves_notsent_lowat_unchanged_and_explicit_listen_with_applies_16384() {
    let mut run = Run::new();

    // 1. Default listener (`notsent_lowat == 0`): TLS accept must NOT mutate TCP_NOTSENT_LOWAT.
    let default_server = run.serving();
    let c1 = client(default_server.port, Some("alpha.test"), &[b"http/1.1"]);
    let key1 = run.take(&default_server, &c1);
    let hello1 = run.hello(key1);
    assert_eq!(hello1.error, IoError::OK);
    let leaf = fixture("alpha.der");
    let secret = run.serving_key("alpha", b"tls_serve");
    let accepted1 = run.serve(hello1.value, &[&leaf], secret, &[b"http/1.1"]);
    assert_eq!(accepted1.error, IoError::OK);
    let fd1 = run.files.sockets.fd(accepted1.value);
    assert_eq!(
        get_notsent_lowat(fd1),
        0,
        "F11: tls.accept must not silently set TCP_NOTSENT_LOWAT = 16384"
    );
    run.release_halves(accepted1.value);
    let _ = c1.peer.joined().unwrap();
    unsafe { hirsel_core_socket_drop(&raw mut *run.context, default_server.listener) };

    // 2. Explicit `listen_with(..., notsent_lowat: 16384)`: accepted TLS socket observes 16384.
    let mut opts = TcpOptions::defaults();
    opts.notsent_lowat = 16_384;
    let abi = TcpOptionsAbi::encode(&opts, 0);
    let explicit = unsafe {
        hirsel_core_host_listen_with(
            &raw mut *run.context,
            run.net,
            0,
            0,
            0x7f000001,
            0,
            8,
            &abi,
            1,
        )
    };
    assert_eq!(explicit.error, IoError::OK);
    let explicit_server = Server {
        listener: explicit.value,
        port: explicit.port,
    };
    let c2 = client(explicit_server.port, Some("alpha.test"), &[b"http/1.1"]);
    let key2 = run.take(&explicit_server, &c2);
    let hello2 = run.hello(key2);
    assert_eq!(hello2.error, IoError::OK);
    let secret2 = run.serving_key("alpha", b"tls_serve");
    let accepted2 = run.serve(hello2.value, &[&leaf], secret2, &[b"http/1.1"]);
    assert_eq!(accepted2.error, IoError::OK);
    let fd2 = run.files.sockets.fd(accepted2.value);
    assert_eq!(
        get_notsent_lowat(fd2),
        16_384,
        "explicit listen_with(notsent_lowat: 16384) must propagate through accept and tls.accept"
    );
    run.release_halves(accepted2.value);
    let _ = c2.peer.joined().unwrap();
    unsafe { hirsel_core_socket_drop(&raw mut *run.context, explicit_server.listener) };
}

#[cfg(target_os = "linux")]
#[test]
fn p3_s3_law4_tls_connect_and_accept_refuse_stamped_sockets() {
    use hirsel_core_net::tcp_options::{
        OPTION_UNSUPPORTED, TimestampConfig, TimestampDomain, TimestampMask,
    };

    let mut run = Run::new();
    let mut stamped = TcpOptions::defaults();
    stamped.stamps = Some(TimestampConfig {
        domain: TimestampDomain::Software,
        mask: TimestampMask {
            rx: true,
            tx_sw: true,
            ..TimestampMask::default()
        },
    });
    let abi = TcpOptionsAbi::encode(&stamped, run.clock);

    // 1. Server side: accepted socket from stamped listener is refused by tls.hello with OPTION_UNSUPPORTED.
    let l = unsafe {
        hirsel_core_host_listen_with(
            &raw mut *run.context,
            run.net,
            0,
            0,
            0x7f000001,
            0,
            8,
            &abi,
            1,
        )
    };
    assert_eq!(l.error, IoError::OK);
    let server = Server {
        listener: l.value,
        port: l.port,
    };
    let c1 = client(server.port, Some("alpha.test"), &[b"http/1.1"]);
    let accepted = run.take(&server, &c1);
    let hello = run.hello(accepted);
    assert_eq!(
        hello.error,
        IoError {
            tag: 8,
            code: OPTION_UNSUPPORTED,
        },
        "tls.hello/accept must refuse stamped socket with OPTION_UNSUPPORTED"
    );
    let _ = c1.peer.joined();
    unsafe { hirsel_core_socket_drop(&raw mut *run.context, server.listener) };

    // 2. Client side: stamped socket from connect_with is refused by tls.connect with OPTION_UNSUPPORTED.
    let plain_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let plain_port = plain_listener.local_addr().unwrap().port();
    let c2 = unsafe {
        hirsel_core_host_connect_with(
            &raw mut *run.context,
            run.net,
            0,
            0,
            0x7f000001,
            plain_port,
            &abi,
            0,
            0,
            0,
            1,
        )
    };
    assert_eq!(c2.error, IoError::OK);
    let _accepted_plain = plain_listener.accept().unwrap();
    let mut protocol_out = [0u8; 255];
    let mut protocol = Buffer {
        data: protocol_out.as_mut_ptr(),
        len: 0,
        capacity: protocol_out.len(),
    };
    let mut peer_out = [0u8; 32];
    let empty_view = hirsel_rt_kernel::process::View {
        data: ptr::null(),
        len: 0,
    };
    let empty_buf = Buffer {
        data: ptr::null_mut(),
        len: 0,
        capacity: 0,
    };
    let name = b"alpha.test";
    let name_view = hirsel_rt_kernel::process::View {
        data: name.as_ptr(),
        len: name.len(),
    };
    let outcome = unsafe {
        hirsel_core_host_tls_connect(
            &raw mut *run.context,
            run.net,
            c2.value,
            &name_view,
            0,
            &empty_buf,
            &empty_view,
            &empty_view,
            0,
            &mut protocol,
            &mut peer_out,
            0,
            0,
            0,
            1,
        )
    };
    assert_eq!(
        outcome.error,
        IoError {
            tag: 8,
            code: OPTION_UNSUPPORTED,
        },
        "tls.connect must refuse stamped socket with OPTION_UNSUPPORTED"
    );
}
