//! A local operator issues a short-lived SPAKE2 code. Its random slot is public.
use super::transport::{CONNECT_TIMEOUT, tls};
use hirsel_core_ids::hex;
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::{
    collections::BTreeMap,
    io,
    net::TcpStream,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const TTL: Duration = Duration::from_secs(120);
pub(crate) const LOCAL_SOCKET: &str = "launcher-pair.sock";
const PAIRING: &[u8] = b"hirsel-operator-pair/1";
const SLOTS: usize = 32;
const HELLO: usize = 16 + 33 + 32;
const HOST: usize = 33 + 32 + 16;
const MAC: usize = 32;
const FAILURE: &[u8] = &[0];

pub(crate) struct Code {
    slot: [u8; 16],
    password: [u8; 4],
}

impl Code {
    fn parse(text: &str) -> io::Result<Self> {
        let (slot, password) = text.split_once('-').ok_or_else(refused)?;
        let slot = hex::decode(slot)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(refused)?;
        if password.len() != 8 || !password.bytes().all(|n| n.is_ascii_digit()) {
            return Err(refused());
        }
        let password = password
            .parse::<u32>()
            .map_err(|_| refused())?
            .to_le_bytes();
        Ok(Self { slot, password })
    }

    fn start(&self, host: bool) -> (Spake2<Ed25519Group>, Vec<u8>) {
        let password = Password::new(&self.password);
        let operator = Identity::new(PAIRING);
        let host_id = Identity::new(&self.slot);
        if host {
            Spake2::start_b(&password, &operator, &host_id)
        } else {
            Spake2::start_a(&password, &operator, &host_id)
        }
    }
}

#[derive(Default)]
pub(crate) struct Codes(BTreeMap<[u8; 16], (Code, Instant)>);

impl Codes {
    pub(crate) fn issue(&mut self, now: Instant) -> io::Result<String> {
        self.0.retain(|_, (_, expiry)| *expiry > now);
        if self.0.len() >= SLOTS {
            return Err(io::Error::other("too many unused pairing codes"));
        }
        let rng = SystemRandom::new();
        let mut slot = [0; 16];
        loop {
            rng.fill(&mut slot)
                .map_err(|_| io::Error::other("pairing entropy unavailable"))?;
            if !self.0.contains_key(&slot) {
                break;
            }
        }
        const RANGE: u32 = 100_000_000;
        let mut password = [0; 4];
        let number = loop {
            rng.fill(&mut password)
                .map_err(|_| io::Error::other("pairing entropy unavailable"))?;
            let n = u32::from_le_bytes(password);
            if n < u32::MAX / RANGE * RANGE {
                break n % RANGE;
            }
        };
        let text = format!("{}-{number:08}", hex::encode(&slot));
        self.0.insert(
            slot,
            (
                Code {
                    slot,
                    password: number.to_le_bytes(),
                },
                now + TTL,
            ),
        );
        Ok(text)
    }

    pub(crate) fn claim(&mut self, slot: &[u8; 16], now: Instant) -> io::Result<(Code, Instant)> {
        let (code, expiry) = self.0.remove(slot).ok_or_else(refused)?;
        if now >= expiry {
            return Err(refused());
        }
        Ok((code, expiry))
    }
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "pairing refused")
}

async fn read<const N: usize>(socket: &mut (impl AsyncReadExt + Unpin)) -> io::Result<[u8; N]> {
    if socket.read_u32_le().await? as usize != N {
        return Err(refused());
    }
    let mut bytes = [0; N];
    socket.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write(socket: &mut (impl AsyncWriteExt + Unpin), bytes: &[u8]) -> io::Result<()> {
    socket.write_u32_le(bytes.len() as u32).await?;
    socket.write_all(bytes).await
}

fn finish(session: Spake2<Ed25519Group>, share: &[u8; 33]) -> io::Result<hmac::Key> {
    if !tls::point(share[1..].try_into().unwrap()) {
        return Err(refused());
    }
    let shared = session.finish(share).map_err(|_| refused())?;
    Ok(hmac::Key::new(hmac::HMAC_SHA256, &shared))
}

fn transcript(role: u8, hello: &[u8; HELLO], host: &[u8; HOST]) -> Vec<u8> {
    [PAIRING, &[role], hello, host].concat()
}

pub(crate) struct Paired {
    pub(crate) host_key: [u8; 32],
    pub(crate) catalog: u128,
}

pub(crate) fn connect(addr: &str, code: &str, key: [u8; 32]) -> io::Result<Paired> {
    let code = Code::parse(code)?;
    let mut last = io::ErrorKind::AddrNotAvailable.into();
    for address in super::transport::address(addr)? {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(socket) => {
                socket.set_nonblocking(true)?;
                return tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(async {
                        let mut socket = tokio::net::TcpStream::from_std(socket)?;
                        tokio::time::timeout(CONNECT_TIMEOUT, client(&mut socket, code, key))
                            .await
                            .map_err(|_| io::ErrorKind::TimedOut)?
                    });
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

async fn client(
    socket: &mut tokio::net::TcpStream,
    code: Code,
    key: [u8; 32],
) -> io::Result<Paired> {
    let (session, share) = code.start(false);
    let mut hello = [0; HELLO];
    hello[..16].copy_from_slice(&code.slot);
    hello[16..49].copy_from_slice(&share);
    hello[49..].copy_from_slice(&key);
    write(socket, &hello).await?;
    let host = read::<HOST>(socket).await?;
    let shared = finish(session, host[..33].try_into().unwrap())?;
    let confirm = hmac::sign(&shared, &transcript(b'C', &hello, &host));
    write(socket, confirm.as_ref()).await?;
    let proof = read::<MAC>(socket).await?;
    hmac::verify(&shared, &transcript(b'H', &hello, &host), &proof).map_err(|_| refused())?;
    let host_key = host[33..65].try_into().unwrap();
    if !tls::point(host_key) {
        return Err(refused());
    }
    let catalog = u128::from_le_bytes(host[65..].try_into().unwrap());
    Ok(Paired { host_key, catalog })
}

pub(crate) async fn serve(
    mut socket: tokio::net::TcpStream,
    codes: &std::sync::Mutex<Codes>,
    host_key: [u8; 32],
    catalog: impl AsyncFnOnce() -> io::Result<u128>,
    enroll: impl AsyncFnOnce([u8; 32]) -> io::Result<()>,
) -> io::Result<()> {
    let result = async {
        let hello = tokio::time::timeout(CONNECT_TIMEOUT, read::<HELLO>(&mut socket))
            .await
            .map_err(|_| refused())??;
        let (code, expiry) = codes
            .lock()
            .unwrap()
            .claim(hello[..16].try_into().unwrap(), Instant::now())?;
        let deadline = (Instant::now() + CONNECT_TIMEOUT).min(expiry);
        tokio::time::timeout_at(deadline.into(), async {
            let operator_key = hello[49..].try_into().unwrap();
            if !tls::point(operator_key) {
                return Err(refused());
            }
            let (session, share) = code.start(true);
            let shared = finish(session, hello[16..49].try_into().unwrap())?;
            let mut host = [0; HOST];
            host[..33].copy_from_slice(&share);
            host[33..65].copy_from_slice(&host_key);
            host[65..].copy_from_slice(&catalog().await?.to_le_bytes());
            write(&mut socket, &host).await?;
            let proof = read::<MAC>(&mut socket).await?;
            hmac::verify(&shared, &transcript(b'C', &hello, &host), &proof)
                .map_err(|_| refused())?;
            if Instant::now() >= expiry {
                return Err(refused());
            }
            enroll(operator_key).await?;
            let confirmation = hmac::sign(&shared, &transcript(b'H', &hello, &host));
            write(&mut socket, confirmation.as_ref()).await
        })
        .await
        .map_err(|_| refused())?
    }
    .await;
    if result.is_err() {
        let _ = tokio::time::timeout(CONNECT_TIMEOUT, write(&mut socket, FAILURE)).await;
    }
    result
}

#[cfg(test)]
mod laws {
    use super::*;
    use ring::signature::Ed25519KeyPair;
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    fn public_key() -> [u8; 32] {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        tls::Identity::from_pkcs8(pkcs8.as_ref().to_vec())
            .unwrap()
            .public_key
    }

    #[test]
    fn pairing_consumes_a_code_before_key_confirmation() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let host_key = public_key();
        let operator_key = public_key();
        runtime.block_on(async {
            let codes = Mutex::new(Codes::default());
            let enrolled = Mutex::new(Vec::new());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let now = Instant::now();
            let authentic = codes.lock().unwrap().issue(now).unwrap();
            let expired = codes.lock().unwrap().issue(now - TTL).unwrap();
            let good = codes.lock().unwrap().issue(now).unwrap();
            let malformed = codes.lock().unwrap().issue(now).unwrap();
            let (slot, password) = authentic.split_once('-').unwrap();
            let wrong = format!(
                "{slot}-{:08}",
                (password.parse::<u32>().unwrap() + 1) % 100_000_000
            );
            let bad = async |wire: String, bad_share: bool| {
                let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
                let code = Code::parse(&wire).unwrap();
                if bad_share {
                    let mut hello = [0; HELLO];
                    hello[..16].copy_from_slice(&code.slot);
                    hello[16] = b'A';
                    hello[17] = 1; // Compressed identity point.
                    hello[49..].copy_from_slice(&operator_key);
                    write(&mut socket, &hello).await.unwrap();
                    assert_eq!(read::<1>(&mut socket).await.unwrap(), FAILURE);
                    return false;
                }
                client(&mut socket, code, operator_key).await.is_ok()
            };
            let serve_one = async || {
                let (socket, _) = listener.accept().await.unwrap();
                serve(
                    socket,
                    &codes,
                    host_key,
                    async || Ok(42),
                    async |key| {
                        enrolled.lock().unwrap().push(key);
                        Ok(())
                    },
                )
                .await
                .is_ok()
            };
            for (wire, bad_share) in [
                (wrong, false),
                (authentic, false),
                (expired, false),
                (malformed.clone(), true),
                (malformed, false),
            ] {
                assert_eq!(
                    tokio::join!(bad(wire, bad_share), serve_one()),
                    (false, false)
                );
                assert!(enrolled.lock().unwrap().is_empty());
            }
            let attempt = async {
                let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
                client(&mut socket, Code::parse(&good).unwrap(), operator_key)
                    .await
                    .unwrap()
            };
            let (paired, host_confirmed) = tokio::join!(attempt, serve_one());
            assert!(host_confirmed);
            assert_eq!(paired.host_key, host_key);
            assert_eq!(paired.catalog, 42);
            assert_eq!(&*enrolled.lock().unwrap(), &[operator_key]);
            assert_eq!(tokio::join!(bad(good, false), serve_one()), (false, false));
            assert_eq!(&*enrolled.lock().unwrap(), &[operator_key]);
        });
    }
}
