use super::*;
use crate::{Channel, Status, Tag};
use std::{io::BufRead, net::TcpListener, thread};

const TARGET: &str = "x86_64-unknown-linux-gnu";

#[test]
fn release_transport() {
    let rc2: Tag = "1.1.0-rc.2".parse().unwrap();
    let rc10: Tag = "1.1.0-rc.10".parse().unwrap();
    assert!(rc10.cmp_catalog(&rc2).is_gt());
    let build2: Tag = "1.1.0-rc.10+2".parse().unwrap();
    let build10: Tag = "1.1.0-rc.10+10".parse().unwrap();
    assert!(build2.cmp_precedence(&build10).is_eq());
    assert!(build2.cmp_catalog(&build10).is_gt());

    let artifact = b"synthetic compressed bytes";
    let plan = Plan {
        selected: rc10.clone(),
        target: TARGET.into(),
        asset: rc10.asset(TARGET),
        sha256: Digest::of(artifact),
    };
    assert_eq!(
        plan.status(&Channel::Default, Some((&rc2, Digest::of(b"old"))), false)
            .unwrap(),
        Status::Available
    );
    assert_eq!(
        plan.status(
            &Channel::Default,
            Some((&build2, Digest::of(b"other"))),
            false
        )
        .unwrap(),
        Status::Ahead
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asset_request = format!("/{}/{}", rc10.canonical(), plan.asset);
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = io::BufReader::new(&socket);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request, format!("GET {asset_request} HTTP/1.1\r\n"));
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                artifact.len()
            )
            .unwrap();
            socket.write_all(artifact).unwrap();
            socket.write_all(b"\r\n0\r\n\r\n").unwrap();
        }
    });

    let source = ReleaseSource {
        loopback_http: true,
        ..ReleaseSource::new(Assets::Https(base))
    };
    assert!(
        source
            .agent
            .set(Ok(Agent::config_builder().proxy(None).build().new_agent()))
            .is_ok()
    );
    let mut bytes = Vec::new();
    source
        .download_to(&plan, ArchiveLimits::default(), &mut bytes)
        .unwrap();
    assert_eq!(bytes, artifact);
    let limits = ArchiveLimits {
        compressed: 4,
        ..ArchiveLimits::default()
    };
    assert_eq!(
        source
            .download_to(&plan, limits, &mut Vec::new())
            .unwrap_err()
            .code,
        Code::IntegrityFailure
    );
    server.join().unwrap();
}
