use super::*;
use crate::{Status, Tag, TagHistory};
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
    let asset = rc10.asset(TARGET);
    let sums = format!(
        "{} *{asset}\n",
        Digest::of(artifact).to_string().to_uppercase()
    );
    let latest =
        serde_json::json!({"tag": rc10.canonical(), "sums_sha256": Digest::of(sums.as_bytes())});
    let catalog = serde_json::json!({"v":1,"stable":null,"latest":latest}).to_string();

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let sums_request = format!("/{}/SHA256SUMS", rc10.canonical());
    let asset_request = format!("/{}/{asset}", rc10.canonical());
    let server = thread::spawn(move || {
        for (path, body) in [
            ("/channels.json", catalog.as_bytes()),
            (&sums_request, sums.as_bytes()),
            (&asset_request, artifact),
            (&asset_request, artifact),
        ] {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = io::BufReader::new(&socket);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request, format!("GET {path} HTTP/1.1\r\n"));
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
                body.len()
            )
            .unwrap();
            socket.write_all(body).unwrap();
            socket.write_all(b"\r\n0\r\n\r\n").unwrap();
        }
    });

    let catalog = format!("{base}/channels.json").leak();
    let source = ReleaseSource {
        loopback_http: true,
        ..ReleaseSource::new(Assets::Https(base), Some(catalog))
    };
    assert!(
        source
            .agent
            .set(Agent::config_builder().proxy(None).build().new_agent())
            .is_ok()
    );
    let plan = source.resolve(&Channel::Default, TARGET).unwrap();
    assert_eq!(plan.selected, rc10);
    assert_eq!(plan.sha256, Digest::of(artifact));
    assert_eq!(
        plan.status(
            &Channel::Default,
            Some((&rc2, Digest::of(b"old"))),
            &TagHistory::new(),
            false
        )
        .unwrap(),
        Status::Available
    );
    assert_eq!(
        plan.status(
            &Channel::Default,
            Some((&build2, Digest::of(b"other"))),
            &TagHistory::new(),
            false
        )
        .unwrap(),
        Status::Ahead
    );
    let scratch = tempfile::tempdir().unwrap();
    let mut perm = scratch.path().metadata().unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perm.set_mode(0o700);
    std::fs::set_permissions(scratch.path(), perm).unwrap();
    let file = source
        .download(&plan, scratch.path(), ArchiveLimits::default())
        .unwrap();
    assert_eq!(std::fs::read(file.path()).unwrap(), artifact);
    let limits = ArchiveLimits {
        compressed: 4,
        ..ArchiveLimits::default()
    };
    assert_eq!(
        source
            .download(&plan, scratch.path(), limits)
            .unwrap_err()
            .code,
        Code::IntegrityFailure
    );
    server.join().unwrap();
}
