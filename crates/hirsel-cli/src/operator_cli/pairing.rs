//! Single-use invitations authorize an ML-DSA-65 authenticated operator pairing.
mod invitation;
#[cfg(test)]
mod laws;

use super::transport::{CONNECT_TIMEOUT, tls};
use hirsel_core_net::{
    key_wrap::{self, SignAlg, SigningRandom},
    mldsa65, sign_key,
};
pub(crate) use invitation::{Invitation, Invitations, remove_consumed_file};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    io,
    net::TcpStream,
    sync::Mutex,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream as Socket;

pub(crate) const LOCAL_SOCKET: &str = "launcher-pair.sock";
const DOMAIN: &[u8] = b"hirsel-operator-pair/2";
const HELLO: usize = 16 + 32 + 32 + mldsa65::KEY_LEN;
const HOST: usize = 32 + 32 + 16;
const FAILURE: &[u8] = &[0];

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "pairing refused")
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("pairing entropy unavailable"))?;
    Ok(bytes)
}

fn now_seconds() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(io::Error::other)
}

async fn read(socket: &mut Socket, size: usize) -> io::Result<Vec<u8>> {
    if socket.read_u32_le().await? as usize != size {
        return Err(refused());
    }
    let mut bytes = vec![0; size];
    socket.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write(socket: &mut Socket, bytes: &[u8]) -> io::Result<()> {
    socket.write_u32_le(bytes.len() as u32).await?;
    socket.write_all(bytes).await
}

fn transcript(role: u8, expires: u64, founder: &[u8], hello: &[u8], host: &[u8]) -> Vec<u8> {
    [
        DOMAIN,
        &[role],
        &expires.to_le_bytes(),
        founder,
        hello,
        host,
    ]
    .concat()
}

fn sign(key: &sign_key::Generated, message: &[u8]) -> io::Result<Vec<u8>> {
    key_wrap::sign(
        SignAlg::MlDsa65,
        &key.document,
        message,
        SigningRandom::Host,
        None,
    )
    .map_err(|_| io::Error::other("pairing signature unavailable"))
}

fn verify_transport(public: &[u8; 32], message: &[u8], signature: &[u8]) -> io::Result<()> {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public)
        .verify(message, signature)
        .map_err(|_| refused())
}

fn verify(public: &[u8], message: &[u8], signature: &[u8]) -> io::Result<()> {
    if !mldsa65::verify_mldsa65(public, message, signature) {
        return Err(refused());
    }
    Ok(())
}

pub(crate) struct Paired {
    pub(crate) host_key: [u8; 32],
    pub(crate) catalog: u128,
}

pub(crate) fn connect(
    addr: &str,
    invitation: Invitation,
    identity: &sign_key::Generated,
    key: &tls::Identity,
) -> io::Result<Paired> {
    let mut last = io::ErrorKind::AddrNotAvailable.into();
    for address in super::transport::address(addr)? {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(socket) => {
                socket.set_nonblocking(true)?;
                return tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(async {
                        let mut socket = Socket::from_std(socket)?;
                        tokio::time::timeout(
                            CONNECT_TIMEOUT,
                            client(&mut socket, &invitation, identity, key),
                        )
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
    socket: &mut Socket,
    invitation: &Invitation,
    identity: &sign_key::Generated,
    key: &tls::Identity,
) -> io::Result<Paired> {
    let hello = [
        &invitation.slot[..],
        &random::<32>()?,
        &key.public_key,
        &identity.public,
    ]
    .concat();
    write(socket, &hello).await?;
    confirm(socket, invitation, identity, key, &hello).await.map_err(|_| io::Error::new(
        io::ErrorKind::PermissionDenied,
        "pairing did not complete; the invitation may have been claimed by another party. Check hirsel host operators on the founder.",
    ))
}

async fn confirm(
    socket: &mut Socket,
    invitation: &Invitation,
    identity: &sign_key::Generated,
    key: &tls::Identity,
    hello: &[u8],
) -> io::Result<Paired> {
    let host = read(socket, HOST).await?;
    let message = |role| transcript(role, invitation.expires, &invitation.founder, hello, &host);
    verify(
        &invitation.founder,
        &message(b'H'),
        &read(socket, mldsa65::SIG_LEN).await?,
    )?;
    let host_key = host[32..64].try_into().unwrap();
    if !tls::point(host_key) {
        return Err(refused());
    }
    verify_transport(&host_key, &message(b'h'), &read(socket, 64).await?)?;
    let redeem = message(b'C');
    let proof = hmac::sign(&invitation.mac_key(), &redeem);
    write(socket, proof.as_ref()).await?;
    write(socket, &sign(identity, &redeem)?).await?;
    write(socket, &key.sign_pairing(&message(b'c'))?).await?;
    verify(
        &invitation.founder,
        &message(b'A'),
        &read(socket, mldsa65::SIG_LEN).await?,
    )?;
    Ok(Paired {
        host_key,
        catalog: u128::from_le_bytes(host[64..].try_into().unwrap()),
    })
}

// A cancellation can occur after the catalog has begun committing the key.
struct ClaimReport<'a> {
    slot: &'a [u8; 16],
    peer: std::net::SocketAddr,
    outcome: &'static str,
    fingerprint: Option<String>,
}

impl Drop for ClaimReport<'_> {
    fn drop(&mut self) {
        use std::io::Write;
        let _ = writeln!(
            hirsel_guard::output::stderr().lock(),
            "operator pairing slot={} peer={} outcome={} fingerprint={}",
            hirsel_core_ids::hex::encode(self.slot),
            self.peer,
            self.outcome,
            self.fingerprint.as_deref().unwrap_or("-")
        );
    }
}

pub(crate) async fn serve(
    mut socket: Socket,
    invitations: &Mutex<Invitations>,
    founder: &sign_key::Generated,
    host_key: &tls::Identity,
    catalog: impl AsyncFnOnce() -> io::Result<u128>,
    enroll: impl AsyncFnOnce([u8; 32]) -> io::Result<()>,
) -> io::Result<()> {
    let result = async {
        let hello = tokio::time::timeout(CONNECT_TIMEOUT, read(&mut socket, HELLO))
            .await
            .map_err(|_| refused())??;
        let slot: &[u8; 16] = hello[..16].try_into().unwrap();
        let mut report = ClaimReport {
            slot,
            peer: socket.peer_addr()?,
            outcome: "refused",
            fingerprint: None,
        };
        let mut claim = invitations.lock().unwrap().claim(slot)?;
        let verifier = claim.take_verifier();
        let deadline = (Instant::now() + CONNECT_TIMEOUT).min(claim.deadline);
        tokio::time::timeout_at(deadline.into(), async {
            let operator_key = hello[48..80].try_into().unwrap();
            if !tls::point(operator_key) {
                return Err(refused());
            }
            let host = [
                &random::<32>()?[..],
                &host_key.public_key,
                &catalog().await?.to_le_bytes(),
            ]
            .concat();
            let message = |role| transcript(role, claim.expires, &founder.public, &hello, &host);
            write(&mut socket, &host).await?;
            write(&mut socket, &sign(founder, &message(b'H'))?).await?;
            write(&mut socket, &host_key.sign_pairing(&message(b'h'))?).await?;
            let redeem = message(b'C');
            hmac::verify(&verifier, &redeem, &read(&mut socket, 32).await?)
                .map_err(|_| refused())?;
            verify(
                &hello[80..],
                &redeem,
                &read(&mut socket, mldsa65::SIG_LEN).await?,
            )?;
            verify_transport(&operator_key, &message(b'c'), &read(&mut socket, 64).await?)?;
            claim.check_live()?;
            report.fingerprint = Some(super::operators::fingerprint(&operator_key));
            report.outcome = "enrollment-unconfirmed";
            enroll(operator_key).await?;
            report.outcome = "enrolled";
            write(&mut socket, &sign(founder, &message(b'A'))?).await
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
