//! Bounded request/response transport. Only the admission owner starts or
//! retires a worker. Network handlers never own a worker process or its credit.
use super::{Error, ROUTE, snapshot};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod custody;
mod results;
mod signing;
use custody::Custody;

struct Server {
    tls: Arc<rustls::ServerConfig>,
    profile: hirsel_tls::OwnedKex,
    principals: HashSet<[u8; 32]>,
    custody: Mutex<Custody>,
}

type Reply = Result<(u16, Vec<u8>), u16>;
type Key = [u8; 32];

fn hex(text: &str, digits: usize) -> bool {
    text.len() == digits
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn principal(token: &str) -> Option<Key> {
    hex(token.strip_prefix("ht1_")?, 64).then(|| Sha256::digest(token.as_bytes()).into())
}

pub(in crate::request) fn serve(compiler: hirsel_core_ids::CompilerIdentity) -> Result<(), Error> {
    let credentials = PathBuf::from(
        std::env::var_os("CREDENTIALS_DIRECTORY").ok_or("runner service credentials required")?,
    );
    let certificates = CertificateDer::pem_file_iter(credentials.join("tls.pem"))?
        .collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(credentials.join("tls.key"))?;
    let profile = hirsel_tls::OwnedKex::provisioned()?;
    let tls = hirsel_tls::owned_server(profile, certificates, key)?;
    let tokens = fs::read_to_string(credentials.join("tokens"))?;
    let principals = tokens
        .lines()
        .map(|t| {
            principal(t).ok_or("invalid runner token (expected ht1_ and 64 lowercase hex digits)")
        })
        .collect::<Result<HashSet<_>, _>>()?;
    if principals.is_empty() || principals.len() > 1024 {
        return Err("configure between 1 and 1024 runner principals".into());
    }
    let server = Arc::new(Server {
        tls: Arc::new(tls),
        profile,
        principals,
        custody: Mutex::new(Custody::recover(signing::Signer::open(
            compiler,
            &credentials,
        )?)?),
    });
    let listen = std::env::var("HIRSEL_TEST_LISTEN").unwrap_or_else(|_| "[::]:8443".into());
    let listener = Arc::new(TcpListener::bind(listen)?);
    let notify = UnixDatagram::unbound()?;
    notify.send_to(
        b"READY=1",
        std::env::var_os("NOTIFY_SOCKET").ok_or("system manager notification socket required")?,
    )?;
    for _ in 0..8 {
        let server = server.clone();
        let listener = listener.clone();
        std::thread::Builder::new().spawn(move || {
            for socket in listener.incoming().flatten() {
                let _ = server.connection(socket);
            }
        })?;
    }
    loop {
        std::thread::sleep(Duration::from_millis(250));
        server.custody.lock().unwrap().refresh()?;
    }
}

struct Deadline(TcpStream, Instant);

impl Deadline {
    fn left(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}
impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.left()?))?;
        self.0.read(buf)
    }
}
impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.left()?))?;
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Server {
    fn connection(&self, socket: TcpStream) -> Result<(), Error> {
        let mut socket = Deadline(socket, Instant::now() + Duration::from_secs(15));
        let mut tls = rustls::ServerConnection::new(self.tls.clone())?;
        tls.complete_io(&mut socket)?;
        let peer = hirsel_tls::PeerEvidence::from_tls(
            &tls,
            self.profile,
            hirsel_tls::PeerAuth::NoClientCertificate,
            None,
        )?;
        peer.trace();
        let mut reader = BufReader::new(rustls::StreamOwned::new(tls, socket));
        let (status, body) = self
            .request(&mut reader)
            .unwrap_or_else(|status| (status, Vec::new()));
        let mut stream = reader.into_inner();
        let head = format!(
            "HTTP/1.1 {status} Result\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&body)?;
        stream.conn.send_close_notify();
        stream.flush()?;
        // Closing with unread PUT bytes resets TCP and can truncate even a
        // small refusal. Deliver EOF, then drain within this request's deadline.
        stream.sock.0.shutdown(std::net::Shutdown::Write)?;
        if status >= 400 {
            io::copy(
                &mut stream.sock.take((snapshot::WIRE_BYTES + 65536) as u64),
                &mut io::sink(),
            )?;
        }
        Ok(())
    }

    fn request(&self, reader: &mut impl BufRead) -> Reply {
        let mut raw = Vec::new();
        let mut input = reader.by_ref().take(16384);
        loop {
            let at = raw.len();
            if input.read_until(b'\n', &mut raw).map_err(|_| 400u16)? == 0 {
                return Err(400);
            }
            if &raw[at..] == b"\r\n" {
                break;
            }
        }
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        if !request.parse(&raw).map_err(|_| 400u16)?.is_complete() || request.version != Some(1) {
            return Err(400);
        }
        let header = |name| -> Result<Option<&str>, u16> {
            let mut fields = request
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case(name));
            let value = fields
                .next()
                .map(|h| std::str::from_utf8(h.value))
                .transpose()
                .map_err(|_| 400u16)?;
            if fields.next().is_some() {
                return Err(400);
            }
            Ok(value)
        };
        let principal = header("Authorization")?
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(principal)
            .filter(|p| self.principals.contains(p))
            .ok_or(401u16)?;
        if header("Transfer-Encoding")?.is_some() {
            return Err(400);
        }
        let path = request
            .path
            .and_then(|p| p.strip_prefix(ROUTE)?.strip_prefix('/'))
            .ok_or(404u16)?;
        let (id, resource) = path.split_once('/').unwrap_or((path, ""));
        if !hex(id, 32) {
            return Err(404);
        }
        let mut hash = Sha256::new();
        hash.update(principal);
        hash.update(id.as_bytes());
        let key: Key = hash.finalize().into();
        let length = header("Content-Length")?
            .map(|v| v.parse::<u64>())
            .transpose()
            .map_err(|_| 400u16)?
            .unwrap_or(0);
        match (request.method, resource) {
            (Some("PUT"), "") => {
                if header("Content-Type")? != Some("application/vnd.hirsel.test-workspace.v1") {
                    return Err(415);
                }
                if length < 4 || length > snapshot::WIRE_BYTES as u64 {
                    return Err(413);
                }
                let mut file = self.custody.lock().unwrap().reserve(key)?;
                let written = io::copy(&mut reader.take(length), &mut file);
                let mut owner = self.custody.lock().unwrap();
                if written.ok() != Some(length) {
                    owner.cancel(key)?;
                    return Err(400);
                }
                if let Err(status) = owner.start(key, file) {
                    owner.cancel(key)?;
                    return Err(status);
                }
                Ok((202, vec![]))
            }
            (Some("GET"), path) if length == 0 => self.custody.lock().unwrap().read(key, path),
            (Some("DELETE"), "") if length == 0 => {
                self.custody.lock().unwrap().cancel(key)?;
                Ok((204, vec![]))
            }
            _ => Err(404),
        }
    }
}
