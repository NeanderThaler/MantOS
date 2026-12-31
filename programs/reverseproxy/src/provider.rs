use rustls::crypto::CryptoProvider;
use rustls::{CipherSuite, NamedGroup};

pub fn provider() -> CryptoProvider {
    let mut provider = rustls_pure::provider();
    provider
        .kx_groups
        .retain(|group| group.name() == NamedGroup::X25519);
    provider
        .cipher_suites
        .retain(|suite| suite.suite() == CipherSuite::TLS13_AES_128_GCM_SHA256);
    provider
}
