//! Adapts rustls's synchronous certificate callback to a pending provider step.
use super::*;
use crate::host;
use hirsel_rt_kernel::tasks::Outside;
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::Resumption,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, UnixTime},
    time_provider::TimeProvider,
};
use std::{fmt, sync::Mutex};

pub struct Input {
    pub chain: Vec<CertificateDer<'static>>,
    pub name: ServerName<'static>,
    pub now: UnixTime,
    #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
    pub test: Option<Arc<TestTrust>>,
}

pub(super) struct Deferred {
    algorithms: WebPkiSupportedAlgorithms,
    input: Mutex<Option<Input>>,
    #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
    test: Option<Arc<TestTrust>>,
}

impl fmt::Debug for Deferred {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Deferred")
    }
}

impl Deferred {
    pub(super) fn has_input(&self) -> bool {
        self.input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
}

impl ServerCertVerifier for Deferred {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let chain = std::iter::once(leaf)
            .chain(intermediates)
            .map(|der| CertificateDer::from(der.as_ref().to_vec()))
            .collect();
        *self
            .input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Input {
            chain,
            name: name.to_owned(),
            now,
            #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
            test: self.test.clone(),
        });
        // This lets rustls check CertificateVerify and encode into its local
        // buffer. advance() parks before writing or completing the handshake.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[derive(Debug)]
pub(super) struct ProviderClock {
    #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
    pub(super) now: Option<UnixTime>,
}

impl TimeProvider for ProviderClock {
    fn current_time(&self) -> Option<UnixTime> {
        #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
        if self.now.is_some() {
            return self.now;
        }
        hirsel_rt_kernel::host::clock::wall_ms()
            .map(|ms| UnixTime::since_unix_epoch(std::time::Duration::from_millis(ms)))
    }
}

pub(super) fn configure(
    profile: hirsel_tls::TlsProfile,
    alpn: Vec<Vec<u8>>,
    presenting: Option<Arc<super::Presenting>>,
) -> Result<(Arc<ClientConfig>, Arc<Deferred>), Outcome> {
    let crypto = profile.provider();
    #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
    let test = test_trust();
    let clock = Arc::new(ProviderClock {
        #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
        now: test.as_ref().and_then(|t| t.now),
    });
    let verifier = Arc::new(Deferred {
        algorithms: crypto.signature_verification_algorithms,
        input: Mutex::new(None),
        #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
        test,
    });
    // A presenting client offers TLS 1.3 alone, where its certificate is
    // encrypted (TLS-1).
    let versions: &[&rustls::SupportedProtocolVersion] = match presenting {
        Some(_) => &[&rustls::version::TLS13],
        None => profile.versions(),
    };
    let builder = ClientConfig::builder_with_details(crypto, clock)
        .with_protocol_versions(versions)
        .map_err(protocol_error)?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone());
    let mut config = match presenting {
        Some(presenting) => builder.with_client_cert_resolver(presenting),
        None => builder.with_no_client_auth(),
    };
    config.resumption = Resumption::disabled();
    config.alpn_protocols = alpn;
    config.enable_secret_extraction = true;
    Ok((Arc::new(config), verifier))
}

pub struct Completion {
    waiter: Option<Outside>,
    answer: Option<Result<(), Outcome>>,
}

pub(super) struct Job(Arc<Mutex<Completion>>);

impl Job {
    pub(super) fn begin(verifier: &Deferred, token: u64) -> Result<Option<Self>, Outcome> {
        let Some(input) = verifier
            .input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return Ok(None);
        };
        let job = Self(Arc::new(Mutex::new(Completion {
            waiter: Some(Outside::begin()),
            answer: None,
        })));
        let completion = Arc::downgrade(&job.0);
        hirsel_core_net::pool::submit(move || {
            let answer = host::trust::evaluate(&input);
            let published = if let Some(completion) = completion.upgrade()
                && let mut state = completion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                && let Some(waiter) = state.waiter.take()
            {
                state.answer = Some(answer);
                waiter.complete(token);
                true
            } else {
                false
            };
            #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
            if let Some(hook) = input
                .test
                .as_ref()
                .and_then(|test| test.on_complete.as_ref())
            {
                hook(published);
            }
            #[cfg(not(all(feature = "unit-check", target_vendor = "apple")))]
            let _ = published;
        })
        .map_err(transport)?;
        Ok(Some(job))
    }

    pub(super) fn answer(&self) -> Option<Result<(), Outcome>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .answer
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // The worker never holds this lock during Security evaluation. Closing
        // the handoff also releases its scheduler waiter before teardown.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .waiter
            .take();
    }
}

#[cfg(all(feature = "unit-check", target_vendor = "apple"))]
#[derive(Default)]
pub struct TestTrust {
    pub anchors: Option<CertificateDer<'static>>,
    pub now: Option<UnixTime>,
    pub on_evaluate: Option<Box<dyn Fn() + Send + Sync>>,
    pub on_complete: Option<Box<dyn Fn(bool) + Send + Sync>>,
}

#[cfg(all(feature = "unit-check", target_vendor = "apple"))]
thread_local! {
    pub static TEST_TRUST: std::cell::RefCell<Option<Arc<TestTrust>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(feature = "unit-check", target_vendor = "apple"))]
pub fn test_trust() -> Option<Arc<TestTrust>> {
    TEST_TRUST.with_borrow(Clone::clone)
}
