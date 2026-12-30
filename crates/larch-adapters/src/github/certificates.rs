//! Who judges the certificate of a GitHub server.
//!
//! macOS judges it itself. The list of its certificates, which any other system
//! gets, takes a tenth of a second to load there, for each client. A caller who
//! names the trusted certificates gets exactly those on every system.

use super::ClientBuildError;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::connect::HttpConnector;

/// Each names certificates to trust in place of the system's.
const NAMED: [&str; 2] = ["SSL_CERT_FILE", "SSL_CERT_DIR"];

fn macos_judges(is_set: impl Fn(&str) -> bool) -> bool {
    cfg!(target_os = "macos") && !NAMED.into_iter().any(is_set)
}

/// The connector of every GitHub client. A server whose certificate is refused
/// gets no request. When a judge can't be had, there is no connector.
pub(super) fn connector() -> Result<HttpsConnector<HttpConnector>, ClientBuildError> {
    let builder = HttpsConnectorBuilder::new();
    let builder = if macos_judges(|name| std::env::var_os(name).is_some()) {
        builder.try_with_platform_verifier()?
    } else {
        builder.with_native_roots()?
    };
    Ok(builder.https_or_http().enable_http1().build())
}

#[cfg(test)]
mod tests;
