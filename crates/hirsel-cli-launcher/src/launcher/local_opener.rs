use crate::fleet_dev::LocalBucketProcess;
use hirsel_core_ids::hex;
use hirsel_core_net::host_envelope::PrivateBytes;
use ring::rand::{SecureRandom, SystemRandom};
use std::{cell::RefCell, io, rc::Rc};
use zeroize::Zeroizing;

use super::session::{Seat, Writer};

#[derive(Clone)]
pub(super) struct Broker(Rc<RefCell<LocalBucketProcess>>);

pub(super) struct Lease {
    broker: Broker,
    revoke: String,
}

fn command(process: &mut LocalBucketProcess, line: &str, expected: &str) -> io::Result<()> {
    match process.command(line) {
        Ok(reply) if reply == expected => Ok(()),
        Ok(_) => Err(io::Error::other("unexpected local_bucket grant response")),
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

fn revoke(process: &mut LocalBucketProcess, line: &str) {
    if command(process, line, "OK").is_err() && command(process, line, "OK").is_err() {
        process.fence_grants();
    }
}

impl Broker {
    pub(super) fn new(process: LocalBucketProcess) -> Self {
        Self(Rc::new(RefCell::new(process)))
    }

    pub(super) fn opener(
        &self,
        root: &Seat,
        seat: &Seat,
        place: u64,
    ) -> io::Result<(PrivateBytes, Lease)> {
        if place == 0
            || seat.endpoint != root.endpoint
            || seat.region != root.region
            || seat.bucket != root.bucket
            || seat.prefix != format!("{}place/{place}/", root.prefix)
        {
            return Err(io::Error::other(
                "standalone seat does not match the assigned Place",
            ));
        }
        let mut attempt = [0; 16];
        SystemRandom::new()
            .fill(&mut attempt)
            .map_err(|_| io::Error::other("Store opener entropy"))?;
        self.issue(
            root,
            &attempt,
            |grant| {
                grant.u32(1);
                grant.u64(place);
            },
            "OK PROTECTED",
        )
    }

    fn issue(
        &self,
        root: &Seat,
        attempt: &[u8; 16],
        role: impl FnOnce(&mut Writer),
        reply: &str,
    ) -> io::Result<(PrivateBytes, Lease)> {
        let mut process = self.0.borrow_mut();
        let mut entropy = Zeroizing::new([0u8; 48]);
        SystemRandom::new()
            .fill(&mut entropy[..])
            .map_err(|_| io::Error::other("local Bucket grant entropy"))?;
        let id = hex::encode(&entropy[..16]);
        let secret = Zeroizing::new(hex::encode(&entropy[16..]));
        let mut grant = Writer::default();
        grant.bytes(root.bucket.as_bytes());
        grant.bytes(root.prefix.as_bytes());
        grant.0.extend_from_slice(attempt);
        grant.u64(u64::MAX);
        role(&mut grant);
        let data = Zeroizing::new(format!(
            r#"{{"Version":1,"AccessKeyId":"{id}","SecretAccessKey":"{}","Token":"","Expiration":"never"}}"#,
            secret.as_str()
        ));
        let issue = Zeroizing::new(format!(
            "FORK_GRANT {id} {} {}",
            secret.as_str(),
            hex::encode(&grant.0)
        ));
        let revoke_command = format!("REVOKE_GRANT {id} {}", hex::encode(attempt));
        if let Err(error) = command(&mut process, &issue, reply) {
            revoke(&mut process, &revoke_command);
            return Err(error);
        }
        Ok((
            data.as_bytes().to_vec().into(),
            Lease {
                broker: self.clone(),
                revoke: revoke_command,
            },
        ))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        revoke(&mut self.broker.0.borrow_mut(), &self.revoke);
    }
}
