//! Host trust and transport profiles shared by Hirsel HTTP clients.
use rustls::pki_types::CertificateDer;
use std::fmt;
use std::io;
use std::time::Duration;
use ureq::config::{Config, RedirectAuthHeaders};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::{Agent, RequestBuilder};

pub mod owned;

fn direct(timeout: Duration, https: bool, status_as_error: bool, tls: Option<TlsConfig>) -> Config {
    let mut config = Agent::config_builder()
        .max_redirects(0)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .proxy(None)
        .https_only(https)
        .http_status_as_error(status_as_error)
        .timeout_global(Some(timeout));
    if let Some(tls) = tls {
        config = config.tls_config(tls);
    }
    config.build()
}

/// Read a Place catalog directly, with owned TLS for an HTTPS endpoint.
pub fn place_catalog_agent(timeout: Duration, https: bool) -> io::Result<Agent> {
    let config = direct(timeout, https, true, None);
    if https {
        owned::agent(config, hirsel_tls::OwnedKex::provisioned()?)
    } else {
        Ok(config.new_agent())
    }
}

/// Update DNS directly. The caller admits only HTTPS or a loopback HTTP endpoint.
pub fn dns_update_agent(https: bool) -> Result<Agent, NoTrustRoots> {
    let tls = https.then(native_tls).transpose()?;
    Ok(direct(Duration::from_secs(30), https, false, tls).new_agent())
}

/// Contact an authenticated remote test runner directly over owned TLS.
pub fn remote_test_agent(timeout: Duration, profile: hirsel_tls::OwnedKex) -> io::Result<Agent> {
    owned::agent(direct(timeout, true, false, None), profile)
}

/// The package fetch pool uses host roots, the environment proxy and a stall bound.
pub fn package_agent(per_host: usize, total: Option<usize>) -> Result<Agent, NoTrustRoots> {
    let mut config = Agent::config_builder().max_idle_connections_per_host(per_host);
    if let Some(total) = total {
        config = config.max_idle_connections(total);
    }
    Ok(config
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .tls_config(native_tls()?)
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .new_agent())
}

/// A package archive may follow HTTPS redirects without forwarding credentials.
pub fn package_archive_request<B>(request: RequestBuilder<B>) -> RequestBuilder<B> {
    request
        .config()
        .https_only(true)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .build()
}

/// A pinned registry or Git request leaves redirect handling to its caller.
pub fn pinned_package_request<B>(
    request: RequestBuilder<B>,
    silence: Option<Duration>,
) -> RequestBuilder<B> {
    let mut config = request
        .config()
        .https_only(true)
        .max_redirects(0)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .http_status_as_error(false);
    if let Some(silence) = silence {
        config = config.timeout_per_read(Some(silence));
    }
    config.build()
}

/// A secret is attached only to a pinned HTTPS request, with no automatic redirect.
pub fn authenticated_package_request<B>(
    request: RequestBuilder<B>,
    authorization: &ureq::http::HeaderValue,
) -> RequestBuilder<B> {
    let mut authorization = authorization.clone();
    authorization.set_sensitive(true);
    pinned_package_request(request, None).header(ureq::http::header::AUTHORIZATION, authorization)
}

/// The release fetch pool uses host roots and the environment proxy.
pub fn release_agent() -> Result<Agent, NoTrustRoots> {
    Ok(Agent::config_builder()
        .tls_config(native_tls()?)
        .build()
        .new_agent())
}

/// Release requests follow HTTPS redirects without forwarding credentials.
pub fn release_request<B>(request: RequestBuilder<B>) -> RequestBuilder<B> {
    request
        .config()
        .https_only(true)
        .max_redirects(5)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
}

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
