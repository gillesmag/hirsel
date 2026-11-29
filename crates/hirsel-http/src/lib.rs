//! Host trust configuration shared by package and release HTTP clients.
use ureq::tls::{Certificate, RootCerts, TlsConfig};

pub fn native_tls() -> TlsConfig {
    let system_roots = rustls_native_certs::load_native_certs();
    let roots = RootCerts::from(
        system_roots
            .certs
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()).to_owned()),
    );
    TlsConfig::builder()
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .build()
}

#[cfg(test)]
hirsel_guard::install!();
