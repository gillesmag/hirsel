//! An ssh-agent client (draft-miller-ssh-agent): list the Ed25519-family keys and have one
//! sign SSHSIG signed data.

use super::super::Failure;
use super::ssh::{self, Reader};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FAILURE: u8 = 5;
const REQUEST_IDENTITIES: u8 = 11;
const IDENTITIES_ANSWER: u8 = 12;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
/// Longest agent reply read.
const REPLY_LIMIT: usize = 256 * 1024;
/// A security key may wait for a touch.
const TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) struct AgentKey {
    socket: PathBuf,
    blob: Vec<u8>,
    pub(crate) subject: Value,
}

/// Every Ed25519 and FIDO Ed25519 key the agent at `socket` holds, in its order.
pub(crate) fn identities(socket: &Path) -> Result<Vec<AgentKey>, Failure> {
    let reply = exchange(socket, REQUEST_IDENTITIES, &[])?;
    let bad = || {
        format!(
            "{}: malformed ssh-agent identities answer",
            socket.display()
        )
    };
    let mut r = Reader(&reply);
    if r.byte() != Some(IDENTITIES_ANSWER) {
        return Err(bad().into());
    }
    let count = r.u32().ok_or_else(bad)?;
    let mut keys = Vec::new();
    for _ in 0..count {
        let blob = r.string().ok_or_else(bad)?;
        r.string().ok_or_else(bad)?;
        if let Some(subject) = ssh::blob_subject(blob) {
            keys.push(AgentKey {
                socket: socket.to_owned(),
                blob: blob.to_vec(),
                subject,
            });
        }
    }
    if !r.done() {
        return Err(bad().into());
    }
    Ok(keys)
}

impl AgentKey {
    /// The SSHSIG blob the agent's key makes over `msg` under `namespace`.
    pub(crate) fn sign(&self, namespace: &str, msg: &[u8]) -> Result<Vec<u8>, Failure> {
        let mut request = Vec::new();
        ssh::put_string(&mut request, &self.blob);
        ssh::put_string(&mut request, &ssh::signed_data(namespace, msg));
        request.extend(0u32.to_be_bytes());
        let reply = exchange(&self.socket, SIGN_REQUEST, &request)?;
        let mut r = Reader(&reply);
        match r.byte() {
            Some(SIGN_RESPONSE) => {}
            Some(FAILURE) => return Err("ssh-agent refused to sign the intent".into()),
            _ => return Err("malformed ssh-agent sign response".into()),
        }
        let signature = r
            .string()
            .filter(|signature| r.done() && self.well_formed(signature))
            .ok_or("malformed ssh-agent signature")?;
        Ok(ssh::sshsig(&self.blob, namespace, signature))
    }

    /// RFC 8709 §6 `string "ssh-ed25519", string sig`, or PROTOCOL.u2f's FIDO form, which
    /// adds `byte flags, uint32 counter`.
    fn well_formed(&self, signature: &[u8]) -> bool {
        let mut r = Reader(signature);
        let sk = self.subject[0] == "sk-ed25519";
        let kind = if sk { ssh::SK_ED25519 } else { ssh::ED25519 };
        r.string() == Some(kind.as_bytes())
            && r.string().is_some_and(|sig| sig.len() == 64)
            && (!sk || (r.byte().is_some() && r.u32().is_some()))
            && r.done()
    }
}

fn exchange(socket: &Path, kind: u8, payload: &[u8]) -> Result<Vec<u8>, Failure> {
    let unreachable = || format!("{}: ssh-agent did not answer", socket.display());
    let mut stream = UnixStream::connect(socket).map_err(|_| unreachable())?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut message = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
    message.push(kind);
    message.extend(payload);
    stream.write_all(&message).map_err(|_| unreachable())?;
    let mut length = [0; 4];
    stream.read_exact(&mut length).map_err(|_| unreachable())?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > REPLY_LIMIT {
        return Err(format!("{}: oversized ssh-agent reply", socket.display()).into());
    }
    let mut reply = vec![0; length];
    stream.read_exact(&mut reply).map_err(|_| unreachable())?;
    Ok(reply)
}
