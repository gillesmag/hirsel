//! Store openers on the launcher's loopback bucket use one grant per process.
//! The service serializes grant changes and requests on its engine task.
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
        let mut process = self.0.borrow_mut();
        let mut entropy = Zeroizing::new([0u8; 64]);
        SystemRandom::new()
            .fill(&mut entropy[..])
            .map_err(|_| io::Error::other("Store opener entropy"))?;
        let attempt = &entropy[..16];
        let id = hex::encode(&entropy[16..32]);
        let secret = Zeroizing::new(hex::encode(&entropy[32..]));
        let mut grant = Writer::default();
        grant.bytes(root.bucket.as_bytes());
        grant.bytes(root.prefix.as_bytes());
        grant.0.extend_from_slice(attempt);
        // The lifetime of a serving grant is the process. The in-memory bucket
        // also drops all grants when the launcher goes away.
        grant.u64(u64::MAX);
        grant.u32(3); // local_bucket.StoreOpener
        grant.u64(place);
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
        if let Err(error) = command(&mut process, &issue, "OK PROTECTED") {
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
