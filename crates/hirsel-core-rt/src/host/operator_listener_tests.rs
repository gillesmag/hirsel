use crate::provider_tests::Fixture;
use hirsel_rt_host::host::unix_api as os_unix;
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::provider::{Buffer, IoError};
use std::fs::File;

/// The launcher's operator listener (docs/spec/launch.md "Starting the host"): the first
/// UNIX_LISTEN adopts it only when the grant names the very socket the launcher bound it at,
/// and its accept closes a connection from any UID but the operator's and takes the next one.
/// The launcher binds through `/proc/self/fd/<dir>` on Linux, a directory the host never holds.
#[test]
fn operator_listener_is_private() {
    use hirsel_core_net::GrantRule;
    use hirsel_rt_host::{net, os::InheritedOperator, unix_net::*};
    use std::io::Read;
    use std::os::unix::{
        fs::MetadataExt,
        net::{UnixListener, UnixStream},
    };

    fn carrier(data: &[u8]) -> Buffer {
        Buffer {
            data: data.as_ptr().cast_mut(),
            len: data.len(),
            capacity: 0,
        }
    }
    fn bind_through_descriptor(dir: &std::path::Path) -> (UnixListener, (u64, u64)) {
        let held = File::open(dir).unwrap();
        #[cfg(target_os = "linux")]
        let at = std::path::PathBuf::from(format!(
            "/proc/self/fd/{}/operator.sock",
            std::os::fd::AsRawFd::as_raw_fd(&held)
        ));
        #[cfg(target_os = "macos")]
        let at = dir.join("operator.sock");
        let listener = UnixListener::bind(&at).unwrap();
        let meta = std::fs::symlink_metadata(dir.join("operator.sock")).unwrap();
        drop(held);
        (listener, (meta.dev(), meta.ino()))
    }
    crate::openat2_required::require();
    // SAFETY: geteuid has no failure.
    let uid = unsafe { libc::geteuid() };
    let root = carrier(b"test");
    for (named, elsewhere, admitted) in [
        ("decoy", false, false),
        ("operator.sock", true, false),
        ("operator.sock", false, true),
    ] {
        let mut files = Box::new(host_file::Files::default());
        let mut f = Fixture::new();
        // SAFETY: both allocations are pinned until the fixture is dropped.
        unsafe { (*f.context).host_files = files.handle().into() };
        let dir = f.root.path().join("granted");
        let other = f.root.path().join("other");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&other).unwrap();
        let bound = dir.join("operator.sock");
        let _decoy = UnixListener::bind(dir.join("decoy")).unwrap();
        let (listener, identity, _granted) = if elsewhere {
            let (listener, identity) = bind_through_descriptor(&other);
            (
                listener,
                identity,
                Some(UnixListener::bind(&bound).unwrap()),
            )
        } else {
            let (listener, identity) = bind_through_descriptor(&dir);
            (listener, identity, None)
        };
        *f.os.inherited_unix.get_mut().unwrap() = Some(InheritedOperator {
            listener: listener.into(),
            uid,
            bound: identity,
        });
        f.os.unix_roots
            .insert("test".into(), File::open(&dir).unwrap().into());
        let provider = f.os.provider();
        let rules = net::RulesStorage::new(
            [GrantRule::parse(&format!("UnixListen test {named}")).unwrap()].into_iter(),
        );
        let n = files.registry.grant(provider, rules.handle());
        let out = unsafe {
            hirsel_core_host_listen_unix(f.context, n, &root, &carrier(named.as_bytes()), 4, 1)
        };
        if !admitted {
            assert_eq!(
                out.error,
                IoError { tag: 1, code: 0 },
                "the inherited listener was adopted for a socket it is not bound at \
                 ({named}, elsewhere: {elsewhere})"
            );
            continue;
        }
        assert_eq!(out.error, IoError::OK);
        let fd = files.sockets.fd(out.value);
        let only = os_unix::admitted(&f.os, out.value);
        let _client = UnixStream::connect(&bound).unwrap();
        let Ok(Some(accepted)) = os_unix::accept(&mut files.sockets, fd, only) else {
            panic!("the operator's own UID is admitted");
        };
        assert!(files.sockets.release(accepted.value));
        let mut stranger = UnixStream::connect(&bound).unwrap();
        let rejected = os_unix::accept(&mut files.sockets, fd, only.map(|u| u + 1));
        assert!(matches!(rejected, Ok(None)), "another UID was accepted");
        assert_eq!(stranger.read(&mut [0]).unwrap(), 0);
        unsafe { net::hirsel_core_socket_drop(f.context, out.value) };
    }
}
