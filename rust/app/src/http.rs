//! Connections to other servers. They are encrypted with rustls and `ring`, like those for email, and trust the
//! certificates that are built into the program, so that the image needs none.

use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::CryptoProvider;
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

const CONNECT: Duration = Duration::from_secs(10);

/// A client for requests that take at most this long. A status such as 404 is an answer, not an error. It follows no
/// redirects, because a key or a signature must not go to another address. Make one only while it is used: its
/// certificates take memory.
pub fn client(at_most: Duration) -> ConfigBuilder<AgentScope> {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(encryption())
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(CONNECT))
        .timeout_global(Some(at_most))
        .http_status_as_error(false)
        .max_redirects(0)
}

// rustls marks `ring` as old because it has no key exchange that withstands a quantum computer. It is kept because
// lettre builds it anyway, and it is much smaller than the other one.
#[expect(deprecated)]
pub fn encryption() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}
