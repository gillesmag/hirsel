use super::*;
use crate::{Channel, Status, Tag};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

const TARGET: &str = "x86_64-unknown-linux-gnu";
const ARTIFACT: &[u8] = b"synthetic compressed bytes";

// Throwaway PKI fixtures shared with `crates/hirsel-cli/tests/native_roots/` and
// `crates/hirsel-http`: `ca.pem` signs `good.pem`, `expired.pem` and `wrong_name.pem`;
// `untrusted.pem` is signed by a stranger CA for the same `DNS:localhost` name.
const TRUSTED_CA: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/ca.pem");
const TRUSTED_CERT: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/good.pem");
const TRUSTED_KEY: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/leaf.key");
const STRANGER_CERT: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/untrusted.pem");
const STRANGER_KEY: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/untrusted.key");
const EXPIRED_CERT: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/expired.pem");
const WRONG_NAME_CERT: &[u8] = include_bytes!("../../hirsel-cli/tests/native_roots/wrong_name.pem");

#[derive(Clone, Copy)]
enum Scenario {
    Ok,
    MaxRedirects,
    TooManyRedirects,
    Downgrade,
    Http404,
    Chunked,
    Truncated,
    Stall,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RequestRecord {
    listener: &'static str,
    path: String,
    authorization: Option<String>,
}

struct ServerState {
    asset_path: String,
    plain_port: Mutex<u16>,
    trusted_port: Mutex<u16>,
    scenario: Mutex<Scenario>,
    requests: Mutex<Vec<RequestRecord>>,
    stall_release: (Mutex<bool>, Condvar),
}

impl ServerState {
    fn new(asset_path: String) -> Self {
        Self {
            asset_path,
            plain_port: Mutex::new(0),
            trusted_port: Mutex::new(0),
            scenario: Mutex::new(Scenario::Ok),
            requests: Mutex::new(Vec::new()),
            stall_release: (Mutex::new(false), Condvar::new()),
        }
    }

    fn set_scenario(&self, scenario: Scenario) {
        self.requests.lock().unwrap().clear();
        *self.scenario.lock().unwrap() = scenario;
        *self.stall_release.0.lock().unwrap() = false;
    }

    fn take_requests(&self) -> Vec<RequestRecord> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }

    fn release_stall(&self) {
        *self.stall_release.0.lock().unwrap() = true;
        self.stall_release.1.notify_all();
    }
}

fn trust_only(ca_pem: &[u8]) -> ureq::tls::TlsConfig {
    let certs: Vec<_> = CertificateDer::pem_slice_iter(ca_pem)
        .map(|cert| ureq::tls::Certificate::from_der(cert.unwrap().as_ref()).to_owned())
        .collect();
    assert!(!certs.is_empty());
    ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::from(certs))
        .unversioned_rustls_crypto_provider(hirsel_tls::public_provider())
        .build()
}

fn server_tls(chain: &[u8], key: &[u8]) -> Arc<rustls::ServerConfig> {
    let certs: Vec<_> = CertificateDer::pem_slice_iter(chain)
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(key).unwrap();
    Arc::new(
        rustls::ServerConfig::builder_with_provider(hirsel_tls::public_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap(),
    )
}

fn serve_tls(label: &'static str, chain: &[u8], key: &[u8], state: Arc<ServerState>) -> u16 {
    let config = server_tls(chain, key);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else { continue };
            let config = config.clone();
            let state = state.clone();
            thread::spawn(move || {
                let _ = socket.set_read_timeout(Some(Duration::from_secs(30)));
                let tls = rustls::ServerConnection::new(config).unwrap();
                let stream = rustls::StreamOwned::new(tls, socket);
                handle_connection(label, stream, &state);
            });
        }
    });
    port
}

fn serve_plain(label: &'static str, state: Arc<ServerState>) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else { continue };
            let state = state.clone();
            thread::spawn(move || {
                let _ = socket.set_read_timeout(Some(Duration::from_secs(30)));
                handle_connection(label, socket, &state);
            });
        }
    });
    port
}

fn handle_connection<S: Read + Write>(label: &'static str, stream: S, state: &ServerState) {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_owned();
    let mut authorization = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if line == "\r\n" => break,
            Ok(_) => {
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("authorization")
                {
                    authorization = Some(value.trim().to_owned());
                }
            }
        }
    }
    let scenario = {
        let mut requests = state.requests.lock().unwrap();
        requests.push(RequestRecord {
            listener: label,
            path: path.clone(),
            authorization,
        });
        *state.scenario.lock().unwrap()
    };
    let mut stream = reader.into_inner();

    // Any server that is supposed to be refused (stranger CA, expired, wrong name, plain HTTP)
    // serves the exact valid artifact bytes, so only the transport policy can make the case fail.
    if label != "trusted" {
        send_bytes(&mut stream, "200 OK", "application/octet-stream", ARTIFACT);
        return;
    }

    let trusted_port = *state.trusted_port.lock().unwrap();
    let plain_port = *state.plain_port.lock().unwrap();

    if path == state.asset_path {
        match scenario {
            Scenario::Ok => {
                send_redirect(
                    &mut stream,
                    &format!("https://localhost:{trusted_port}/hop/1"),
                );
            }
            Scenario::MaxRedirects => {
                send_redirect(
                    &mut stream,
                    &format!("https://localhost:{trusted_port}/hop/5"),
                );
            }
            Scenario::TooManyRedirects => {
                send_redirect(
                    &mut stream,
                    &format!("https://localhost:{trusted_port}/hop/6"),
                );
            }
            Scenario::Downgrade => {
                send_redirect(&mut stream, &format!("http://localhost:{plain_port}/hop/1"));
            }
            Scenario::Http404 => {
                send_bytes(
                    &mut stream,
                    "404 Not Found",
                    "text/html",
                    b"<!DOCTYPE html><html><body>Not Found</body></html>\n",
                );
            }
            Scenario::Chunked => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                    ARTIFACT.len()
                );
                let _ = stream.write_all(ARTIFACT);
                let _ = stream.write_all(b"\r\n0\r\n\r\n");
                let _ = stream.flush();
            }
            Scenario::Truncated => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    ARTIFACT.len()
                );
                let _ = stream.write_all(&ARTIFACT[..ARTIFACT.len() / 2]);
                let _ = stream.flush();
            }
            Scenario::Stall => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    ARTIFACT.len()
                );
                let _ = stream.write_all(&ARTIFACT[..8]);
                let _ = stream.flush();
                let (lock, cvar) = &state.stall_release;
                let mut released = lock.lock().unwrap();
                while !*released {
                    let (guard, timeout) =
                        cvar.wait_timeout(released, Duration::from_secs(5)).unwrap();
                    released = guard;
                    if timeout.timed_out() {
                        break;
                    }
                }
            }
        }
        return;
    }

    if let Some(rest) = path.strip_prefix("/hop/")
        && let Ok(hops) = rest.parse::<usize>()
        && hops > 0
    {
        let left = hops - 1;
        if left > 0 {
            send_redirect(
                &mut stream,
                &format!("https://localhost:{trusted_port}/hop/{left}"),
            );
        } else {
            send_bytes(&mut stream, "200 OK", "application/octet-stream", ARTIFACT);
        }
        return;
    }

    send_bytes(
        &mut stream,
        "404 Not Found",
        "text/plain",
        b"unexpected request\n",
    );
}

fn send_redirect<S: Write>(stream: &mut S, location: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.flush();
}

fn send_bytes<S: Write>(stream: &mut S, status: &str, kind: &str, body: &[u8]) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Mirror `launcher/generations.rs`: stream into an anonymous tempfile and only
/// materialize `archive` in `dir` after `download_to` succeeds.
fn download_staged(
    source: &ReleaseSource,
    plan: &Plan,
    limits: ArchiveLimits,
    dir: &Path,
) -> Result<Vec<u8>> {
    let mut scratch = Vec::new();
    source.download_to(plan, limits, &mut scratch)?;
    fs::write(dir.join(&plan.asset), &scratch).unwrap();
    Ok(scratch)
}

struct InterruptAfterFirstChunk {
    inner: Box<dyn Read>,
    saw_chunk: bool,
}

impl Read for InterruptAfterFirstChunk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.saw_chunk {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "cancelled mid-download",
            ));
        }
        let n = self.inner.read(buf)?;
        assert!(n > 0, "expected initial bytes before stall");
        self.saw_chunk = true;
        Ok(n)
    }
}

#[test]
fn asset_mirror_refuses_https_redirect() {
    let tag: Tag = "1.1.0-rc.10".parse().unwrap();
    let path = "/mirror/v1.1.0-rc.10/hirsel-launcher-x86_64-unknown-linux-gnu";
    let state = Arc::new(ServerState::new(path.into()));
    let port = serve_tls("trusted", TRUSTED_CERT, TRUSTED_KEY, state.clone());
    *state.trusted_port.lock().unwrap() = port;
    let source = ReleaseSource::pinned_https_with_roots(
        &format!("https://localhost:{port}/mirror"),
        trust_only(TRUSTED_CA),
    )
    .unwrap();
    let result = source.asset(&tag, "hirsel-launcher-x86_64-unknown-linux-gnu");
    let seen = state.take_requests();
    assert_eq!(
        seen,
        [RequestRecord {
            listener: "trusted",
            path: path.into(),
            authorization: None,
        }]
    );
    let Err(failure) = result else {
        panic!("HTTPS mirror followed a redirect");
    };
    assert_eq!(failure.code, Code::Unavailable);
    assert!(failure.detail.contains("mirror refused HTTP redirect 302"));
}

#[test]
fn release_transport() {
    let rc2: Tag = "1.1.0-rc.2".parse().unwrap();
    let rc10: Tag = "1.1.0-rc.10".parse().unwrap();
    assert!(rc10.cmp_catalog(&rc2).is_gt());
    let build2: Tag = "1.1.0-rc.10+2".parse().unwrap();
    let build10: Tag = "1.1.0-rc.10+10".parse().unwrap();
    assert!(build2.cmp_precedence(&build10).is_eq());
    assert!(build2.cmp_catalog(&build10).is_gt());

    let plan = Plan {
        selected: rc10.clone(),
        target: TARGET.into(),
        asset: rc10.asset(TARGET),
        sha256: Digest::of(ARTIFACT),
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

    let asset_path = format!("/{}/{}", rc10.canonical(), plan.asset);
    let state = Arc::new(ServerState::new(asset_path.clone()));
    let plain_port = serve_plain("plain", state.clone());
    let trusted_port = serve_tls("trusted", TRUSTED_CERT, TRUSTED_KEY, state.clone());
    let stranger_port = serve_tls("stranger", STRANGER_CERT, STRANGER_KEY, state.clone());
    let expired_port = serve_tls("expired", EXPIRED_CERT, TRUSTED_KEY, state.clone());
    let wrong_name_port = serve_tls("wrong-name", WRONG_NAME_CERT, TRUSTED_KEY, state.clone());
    *state.plain_port.lock().unwrap() = plain_port;
    *state.trusted_port.lock().unwrap() = trusted_port;

    let trusted = ReleaseSource::published();
    use ureq::{SendBody, http::Request, middleware::MiddlewareNext};
    trusted.set_test_agent(
        Agent::config_builder()
            .proxy(None)
            .tls_config(trust_only(TRUSTED_CA))
            .middleware(
                move |mut request: Request<SendBody>, next: MiddlewareNext<'_>| {
                    if request.uri().host() == Some("github.com") {
                        let path = request
                            .uri()
                            .path()
                            .strip_prefix("/hirsel-lang/hirsel/releases/download")
                            .unwrap();
                        *request.uri_mut() = format!("https://localhost:{trusted_port}{path}")
                            .parse()
                            .unwrap();
                    }
                    next.handle(request)
                },
            )
            .build()
            .new_agent(),
    );

    // 1. Chunked transfer + compressed size limit over real loopback TLS.
    state.set_scenario(Scenario::Chunked);
    let out = tempfile::tempdir().unwrap();
    let bytes = download_staged(&trusted, &plan, ArchiveLimits::default(), out.path()).unwrap();
    assert_eq!(bytes, ARTIFACT);
    let limits = ArchiveLimits {
        compressed: 4,
        ..ArchiveLimits::default()
    };
    let out = tempfile::tempdir().unwrap();
    assert_eq!(
        download_staged(&trusted, &plan, limits, out.path())
            .unwrap_err()
            .code,
        Code::IntegrityFailure
    );
    assert!(fs::read_dir(out.path()).unwrap().next().is_none());

    // 2. GitHub-shaped single 302 redirect (and bearer header stripped across redirect).
    state.set_scenario(Scenario::Ok);
    let out = tempfile::tempdir().unwrap();
    let bytes = download_staged(&trusted, &plan, ArchiveLimits::default(), out.path()).unwrap();
    assert_eq!(bytes, ARTIFACT);
    let seen = state.take_requests();
    assert_eq!(
        seen.iter()
            .map(|r| (r.listener, r.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("trusted", asset_path.as_str()), ("trusted", "/hop/1")]
    );
    state.set_scenario(Scenario::Ok);
    let (body, length) = trusted
        .request(
            &format!("https://localhost:{trusted_port}{asset_path}"),
            &plan.asset,
            Some("secret-token"),
        )
        .unwrap();
    let got = metadata(body, length, 1024, &plan.asset).unwrap();
    assert_eq!(got, ARTIFACT);
    let seen = state.take_requests();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].authorization.as_deref(),
        Some("Bearer secret-token")
    );
    assert_eq!(seen[1].authorization, None);

    // 3. Five-hop redirect chain (max_redirects(5) exact boundary).
    state.set_scenario(Scenario::MaxRedirects);
    let out = tempfile::tempdir().unwrap();
    let bytes = download_staged(&trusted, &plan, ArchiveLimits::default(), out.path()).unwrap();
    assert_eq!(bytes, ARTIFACT);
    let seen = state.take_requests();
    assert_eq!(
        seen.iter()
            .map(|r| (r.listener, r.path.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("trusted", asset_path.as_str()),
            ("trusted", "/hop/5"),
            ("trusted", "/hop/4"),
            ("trusted", "/hop/3"),
            ("trusted", "/hop/2"),
            ("trusted", "/hop/1"),
        ]
    );

    // 4. Untrusted CA, expired cert, and wrong-hostname cert: each serves valid bytes,
    // so only certificate verification refuses them. Zero requests reach the server and
    // zero bytes are written.
    for (label, port) in [
        ("stranger", stranger_port),
        ("expired", expired_port),
        ("wrong-name", wrong_name_port),
    ] {
        state.set_scenario(Scenario::Ok);
        let source = ReleaseSource::pinned_https_with_roots(
            &format!("https://localhost:{port}"),
            trust_only(TRUSTED_CA),
        )
        .unwrap();
        let mut partial = Vec::new();
        let failure = source
            .download_to(&plan, ArchiveLimits::default(), &mut partial)
            .unwrap_err();
        assert_eq!(failure.code, Code::Unavailable, "{label}: {failure}");
        assert!(
            failure
                .detail
                .contains("TLS verification or handshake failed"),
            "{label}: unexpected detail: {}",
            failure.detail
        );
        assert!(partial.is_empty(), "{label}: wrote partial bytes");
        assert!(
            state.take_requests().is_empty(),
            "{label}: server received an HTTP request despite invalid TLS cert"
        );
    }

    // 5. Sixth redirect: refused after 6 requests, never reaches /hop/1, zero bytes written.
    state.set_scenario(Scenario::TooManyRedirects);
    let mut partial = Vec::new();
    let failure = trusted
        .download_to(&plan, ArchiveLimits::default(), &mut partial)
        .unwrap_err();
    assert_eq!(failure.code, Code::Unavailable);
    assert!(
        failure.detail.contains("exceeded five redirects"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(partial.is_empty());
    let seen = state.take_requests();
    assert_eq!(
        seen.iter()
            .map(|r| (r.listener, r.path.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("trusted", asset_path.as_str()),
            ("trusted", "/hop/6"),
            ("trusted", "/hop/5"),
            ("trusted", "/hop/4"),
            ("trusted", "/hop/3"),
            ("trusted", "/hop/2"),
        ]
    );

    // 6. http: downgrade redirect: plain listener serves valid bytes, so only https_only
    // refuses it. Zero requests reach plain, zero bytes written.
    state.set_scenario(Scenario::Downgrade);
    let mut partial = Vec::new();
    let failure = trusted
        .download_to(&plan, ArchiveLimits::default(), &mut partial)
        .unwrap_err();
    assert_eq!(failure.code, Code::Unavailable);
    assert!(
        failure.detail.contains("refused a redirect outside HTTPS"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(partial.is_empty());
    let seen = state.take_requests();
    assert_eq!(
        seen.iter()
            .map(|r| (r.listener, r.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("trusted", asset_path.as_str())]
    );

    // 7. 404 HTML page: typed ReleaseMissing (never IntegrityFailure / checksum mismatch),
    // zero bytes written.
    state.set_scenario(Scenario::Http404);
    let mut partial = Vec::new();
    let failure = trusted
        .download_to(&plan, ArchiveLimits::default(), &mut partial)
        .unwrap_err();
    assert_eq!(failure.code, Code::ReleaseMissing);
    assert!(
        failure.detail.contains("returned HTTP 404"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(
        !failure.detail.contains("checksum mismatch"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(partial.is_empty());
    let seen = state.take_requests();
    assert_eq!(
        seen.iter()
            .map(|r| (r.listener, r.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("trusted", asset_path.as_str())]
    );

    // 8. Truncated mid-download: server closes halfway through Content-Length; staged
    // download fails with IntegrityFailure and writes no file to the destination dir.
    state.set_scenario(Scenario::Truncated);
    let out = tempfile::tempdir().unwrap();
    let failure =
        download_staged(&trusted, &plan, ArchiveLimits::default(), out.path()).unwrap_err();
    assert_eq!(failure.code, Code::IntegrityFailure);
    assert!(
        failure.detail.contains("truncated"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(fs::read_dir(out.path()).unwrap().next().is_none());

    // 9. Cancel mid-download while server stalls: first chunk arrives over TLS, then
    // the transfer is interrupted; returns Code::Interrupted and leaves no partial file.
    state.set_scenario(Scenario::Stall);
    let out = tempfile::tempdir().unwrap();
    let (body, length) = trusted.asset(&plan.selected, &plan.asset).unwrap();
    let mut reader = InterruptAfterFirstChunk {
        inner: body,
        saw_chunk: false,
    };
    let mut scratch = Vec::new();
    let failure = stream(
        &mut reader,
        length,
        ArchiveLimits::default().compressed,
        &plan.asset,
        &mut scratch,
    )
    .unwrap_err();
    state.release_stall();
    assert_eq!(failure.code, Code::Interrupted);
    assert!(
        failure.detail.contains("transfer interrupted"),
        "unexpected detail: {}",
        failure.detail
    );
    assert!(reader.saw_chunk);
    assert!(fs::read_dir(out.path()).unwrap().next().is_none());
}
