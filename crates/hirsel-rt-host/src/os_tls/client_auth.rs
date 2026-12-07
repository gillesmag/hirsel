//! `tls.connect_presenting`'s one credential (TLS-1, client certificates):
//! the client presents it when the server asks and records whether it did.
use super::server::{KeyLoad, TlsSigningKey, certified};
use crate::net::tls_failure;
use hirsel_core_net::key_wrap::TlsVerifyRole;
use hirsel_rt_kernel::provider::Outcome;
use rustls::{
    SignatureScheme, client::ResolvesClientCert, pki_types::CertificateDer, sign::CertifiedKey,
};
use std::sync::{Arc, Mutex};

/// What the server's CertificateRequest found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// No CertificateRequest: `Tls(Unrequested)`.
    No,
    /// The request named a scheme the key signs, and the chain went.
    Presented,
    /// The request named no scheme the key signs: `Tls(Protocol(0))`.
    NoScheme,
}

/// The chain and the key, checked against the leaf, for the one handshake
/// they were loaded for. The configuration holding them is never cached.
#[derive(Debug)]
pub(crate) struct Presenting {
    key: Arc<CertifiedKey>,
    asked: Mutex<Asked>,
}

impl Presenting {
    /// Load the PKCS#8 document and check it against the leaf: `Err` is
    /// `Tls(Key)`, before any byte is sent. Loading can take milliseconds of
    /// CPU, so the caller runs this off the slot.
    pub(crate) fn load(
        chain: Vec<CertificateDer<'static>>,
        document: Option<&[u8]>,
    ) -> Result<Arc<Self>, Outcome> {
        let key =
            match document.map(|document| TlsSigningKey::load(document, TlsVerifyRole::Client)) {
                Some(Ok(key)) => key,
                None | Some(Err(KeyLoad::Invalid)) => return Err(tls_failure(8, 0)),
                Some(Err(KeyLoad::Random(reason))) => hirsel_rt_kernel::run_stop::raise(
                    hirsel_rt_kernel::run_stop::Stop::from_bytes(reason.as_bytes()),
                ),
            };
        let key = certified(chain, key).ok_or_else(|| tls_failure(8, 0))?;
        Ok(Arc::new(Self {
            key,
            asked: Mutex::new(Asked::No),
        }))
    }

    /// The handshake's verdict on the credential once the server is verified.
    pub(crate) fn verdict(&self) -> Result<(), Outcome> {
        match *self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Asked::Presented => Ok(()),
            Asked::No => Err(tls_failure(10, 0)),
            Asked::NoScheme => Err(tls_failure(4, 0)),
        }
    }
}

impl ResolvesClientCert for Presenting {
    /// rustls asks only on a CertificateRequest. The request's authorities
    /// and filters are not read: there is one credential to offer. With no
    /// scheme it signs, rustls sends an empty Certificate and `verdict` fails.
    fn resolve(&self, _: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        let usable = self.key.key.choose_scheme(schemes).is_some();
        *self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = if usable {
            Asked::Presented
        } else {
            Asked::NoScheme
        };
        usable.then(|| self.key.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}
