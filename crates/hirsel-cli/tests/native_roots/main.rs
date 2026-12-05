//! The real `hirsel` binary against a loopback TLS server, with hostile trust bundles
//! in `SSL_CERT_FILE` and hostile server certificates.
//!
//! The chains come from rustls `test-ca/ecdsa-p256` (`ca.pem`, `good.pem`, `leaf.key`) and
//! `test-ca/ecdsa-p384` (`untrusted.*`). `expired.pem` and `wrong_name.pem` are leaves the
//! p256 intermediate signed, and `self_signed.pem` is a badssl-style self-signed CA leaf.
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::{fs, thread, time::Duration};

hirsel_guard::install!();

const CA: &[u8] = include_bytes!("ca.pem");
const GOOD: &[u8] = include_bytes!("good.pem");
const LEAF_KEY: &[u8] = include_bytes!("leaf.key");
const EXPIRED: &[u8] = include_bytes!("expired.pem");
const WRONG_NAME: &[u8] = include_bytes!("wrong_name.pem");
const SELF_SIGNED: &[u8] = include_bytes!("self_signed.pem");
const UNTRUSTED: &[u8] = include_bytes!("untrusted.pem");
const UNTRUSTED_KEY: &[u8] = include_bytes!("untrusted.key");

/// The typed refusal `hirsel-http` raises when no usable trust anchor loaded.
const REFUSAL: &str = "no usable TLS trust roots";
const CATALOG: &str =
    r#"{"version":2,"launch":{"digest":[],"target":"t","n_place":"0"},"entries":[]}"#;
const LISTING: &str = "Entries (target t, n_place 0):\n";

fn driver() -> PathBuf {
    let path = std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("HIRSEL_DEV_TEST_DRIVER");
    hirsel_native_fixtures::workspace()
        .join(path)
        .canonicalize()
        .unwrap()
}

/// Serves every connection with `chain`: the Place manifest at `/manifest.json`, 404 elsewhere.
fn serve(chain: &[u8], key: &[u8]) -> u16 {
    let config =
        rustls::ServerConfig::builder_with_provider(hirsel_tls::OwnedKex::Hybrid.provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                CertificateDer::pem_slice_iter(chain)
                    .collect::<Result<_, _>>()
                    .unwrap(),
                PrivateKeyDer::from_pem_slice(key).unwrap(),
            )
            .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else { continue };
            let config = config.clone();
            thread::spawn(move || {
                socket
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                let tls = rustls::ServerConnection::new(config).unwrap();
                let mut stream = BufReader::new(rustls::StreamOwned::new(tls, socket));
                let mut line = String::new();
                if stream.read_line(&mut line).is_err() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                loop {
                    line.clear();
                    match stream.read_line(&mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) if line == "\r\n" => break,
                        Ok(_) => {}
                    }
                }
                let (status, body) = match path.as_str() {
                    "/manifest.json" => ("200 OK", CATALOG),
                    _ => ("404 Not Found", ""),
                };
                let mut stream = stream.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.flush();
            });
        }
    });
    port
}

fn command(bundle: &Path) -> Command {
    let mut command = Command::new(driver());
    command
        .env("SSL_CERT_FILE", bundle)
        .env("HIRSEL_TRACE_TLS", "1");
    for name in [
        "SSL_CERT_DIR",
        "HIRSEL_OWNED_TLS_KEX",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        command.env_remove(name);
    }
    command
}

/// `hirsel call` reads the Place manifest through `hirsel_http::owned::agent` (`native_roots`).
fn call(bundle: &Path, port: u16) -> Output {
    command(bundle)
        .args(["call", "--url", &format!("wss://localhost:{port}")])
        .output()
        .unwrap()
}

/// `hirsel add <url>` fetches through the package transport (`native_tls`).
fn add(root: &Path, bundle: &Path, port: u16) -> Output {
    command(bundle)
        .current_dir(root.join("app"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args([
            "add",
            &format!("https://localhost:{port}/p.hpkg"),
            "--package-store",
        ])
        .arg(root.join("packages"))
        .output()
        .unwrap()
}

fn describe(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// One bundle that yields no anchor: both entry points refuse with the typed diagnostic
/// before opening any connection.
fn refuses(failures: &mut Vec<String>, case: &str, root: &Path, bundle: &Path) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    for (entry, output) in [
        ("call", call(bundle, port)),
        ("add", add(root, bundle, port)),
    ] {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() || !stderr.contains(REFUSAL) {
            failures.push(format!(
                "{case} {entry}: expected `{REFUSAL}`\n{}",
                describe(&output)
            ));
        }
        if !matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock) {
            failures.push(format!("{case} {entry}: connected despite no usable roots"));
        }
    }
}

#[test]
fn native_roots_refuse_unusable_bundles_and_hostile_certificates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(
        root.join("app/main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/hirsel.hcfg"),
        "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n",
    )
    .unwrap();
    let ca = root.join("ca.pem");
    fs::write(&ca, CA).unwrap();
    let garbage = root.join("garbage.pem");
    fs::write(&garbage, "this is not a certificate bundle\n\x00\x01\x02\n").unwrap();
    let unreadable = root.join("unreadable.pem");
    fs::write(&unreadable, CA).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        fs::File::open(&unreadable).is_err(),
        "the unreadable case needs a non-root test user"
    );
    // A PEM-framed block whose body is not base64, then the good root.
    let mixed = root.join("mixed.pem");
    let mut bytes =
        b"-----BEGIN CERTIFICATE-----\n!!!! not base64 !!!!\n-----END CERTIFICATE-----\n".to_vec();
    bytes.extend_from_slice(CA);
    fs::write(&mixed, bytes).unwrap();

    let mut failures = Vec::new();
    refuses(&mut failures, "(a) garbage", root, &garbage);
    refuses(&mut failures, "(b) unreadable", root, &unreadable);

    // (c) The good root survives the garbage block; the loader error is counted in the trace.
    let trace = "hirsel-http native roots: anchors=1 ignored=0 errors=1";
    let port = serve(GOOD, LEAF_KEY);
    let output = call(&mixed, port);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        || !output.stdout.starts_with(LISTING.as_bytes())
        || !stderr.contains(trace)
    {
        failures.push(format!(
            "(c) call: expected the listing and `{trace}`\n{}",
            describe(&output)
        ));
    }
    let output = add(root, &mixed, port);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.contains("http status: 404") || !stderr.contains(trace) {
        failures.push(format!(
            "(c) add: expected to reach the server (404) and `{trace}`\n{}",
            describe(&output)
        ));
    }

    // Hostile server certificates against the good root: each refuses with its own rustls error.
    let hostile: [(&str, &[u8], &[u8], &str); 4] = [
        (
            "expired",
            EXPIRED,
            LEAF_KEY,
            "invalid peer certificate: certificate expired: verification time ",
        ),
        (
            "wrong SAN",
            WRONG_NAME,
            LEAF_KEY,
            "invalid peer certificate: certificate not valid for name \"localhost\"; certificate is only valid for ",
        ),
        (
            "untrusted root",
            UNTRUSTED,
            UNTRUSTED_KEY,
            "invalid peer certificate: UnknownIssuer",
        ),
        (
            "self-signed",
            SELF_SIGNED,
            LEAF_KEY,
            // `CertificateError::Other` prints through its `Debug` arm.
            "invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))",
        ),
    ];
    for (case, chain, key, expected) in hostile {
        let output = call(&ca, serve(chain, key));
        let stderr = String::from_utf8_lossy(&output.stderr);
        let matched: Vec<_> = hostile
            .iter()
            .filter(|(_, _, _, error)| stderr.contains(error))
            .map(|(name, ..)| *name)
            .collect();
        if output.status.success() || matched != [case] || !stderr.contains(expected) {
            failures.push(format!(
                "{case}: expected only `{expected}`, matched {matched:?}\n{}",
                describe(&output)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
