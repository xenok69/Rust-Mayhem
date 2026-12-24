//! What all web requests have in common.

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Uses what Windows has for secure connections, including its certificates.
pub(crate) fn tls() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}
