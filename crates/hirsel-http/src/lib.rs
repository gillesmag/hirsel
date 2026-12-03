//! Host trust configuration shared by package and release HTTP clients.
use ureq::tls::{Certificate, RootCerts, TlsConfig};

pub fn native_tls() -> TlsConfig {
    let roots = RootCerts::from(
        rustls_native_certs::load_native_certs()
            .certs
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()).to_owned()),
    );
    TlsConfig::builder()
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(hirsel_tls::public_provider())
        .build()
}

pub mod owned;

pub fn native_roots() -> rustls::RootCertStore {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots
}

#[cfg(test)]
hirsel_guard::install!();
