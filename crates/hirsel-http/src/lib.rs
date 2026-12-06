//! Host trust configuration shared by package and release HTTP clients.
use rustls::pki_types::CertificateDer;
use std::fmt;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

pub mod owned;

/// No usable trust anchor loaded from `SSL_CERT_FILE`, `SSL_CERT_DIR` or the platform store.
/// A secure client refuses rather than verify against an empty or truncated root set.
#[derive(Clone, Debug)]
pub struct NoTrustRoots {
    ignored: usize,
    errors: Vec<String>,
}

impl fmt::Display for NoTrustRoots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no usable TLS trust roots in SSL_CERT_FILE, SSL_CERT_DIR or the platform store \
             ({} unusable certificates, {} load errors)",
            self.ignored,
            self.errors.len()
        )?;
        for error in &self.errors {
            write!(f, "; {error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for NoTrustRoots {}

struct Roots {
    certs: Vec<CertificateDer<'static>>,
    store: rustls::RootCertStore,
}

fn load() -> Result<Roots, NoTrustRoots> {
    trust(rustls_native_certs::load_native_certs())
}

/// Admits the loaded certificates; partial failures are counted in the `HIRSEL_TRACE_TLS` trace.
fn trust(loaded: rustls_native_certs::CertificateResult) -> Result<Roots, NoTrustRoots> {
    let mut store = rustls::RootCertStore::empty();
    let (anchors, ignored) = store.add_parsable_certificates(loaded.certs.iter().cloned());
    if std::env::var_os("HIRSEL_TRACE_TLS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!(
            "hirsel-http native roots: anchors={anchors} ignored={ignored} errors={}",
            loaded.errors.len()
        );
    }
    if anchors == 0 {
        return Err(NoTrustRoots {
            ignored,
            errors: loaded.errors.iter().map(ToString::to_string).collect(),
        });
    }
    Ok(Roots {
        certs: loaded.certs,
        store,
    })
}

pub fn native_tls() -> Result<TlsConfig, NoTrustRoots> {
    let roots = RootCerts::from(
        load()?
            .certs
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()).to_owned()),
    );
    Ok(TlsConfig::builder()
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(hirsel_tls::public_provider())
        .build())
}

pub fn native_roots() -> Result<rustls::RootCertStore, NoTrustRoots> {
    Ok(load()?.store)
}

/// True when an `io::Error` from `ureq` / `rustls::ConnectionCommon::complete_io`
/// wraps a `rustls::Error` (for example certificate verification or handshake failure).
pub fn is_tls_io_error(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<rustls::Error>())
}

#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject;

    /// Certificates that load as PEM but are not usable anchors are counted, and a bundle
    /// of only those refuses instead of yielding an empty root store.
    #[test]
    fn unusable_certificates_are_counted_and_refuse_alone() {
        let ca = CertificateDer::from_pem_slice(include_bytes!(
            "../../hirsel-cli/tests/native_roots/ca.pem"
        ))
        .unwrap();
        let junk = CertificateDer::from(vec![0x30, 0x03, 0x02, 0x01, 0x00]);
        let mut mixed = rustls_native_certs::CertificateResult::default();
        mixed.certs.extend([junk.clone(), ca]);
        assert_eq!(trust(mixed).unwrap().store.len(), 1);
        let mut alone = rustls_native_certs::CertificateResult::default();
        alone.certs.push(junk);
        let refusal = trust(alone).err().unwrap();
        assert_eq!(refusal.ignored, 1);
        assert!(refusal.errors.is_empty());
    }
}
