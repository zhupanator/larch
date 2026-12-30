//! Who judges the certificate of a GitHub server.
//!
//! macOS judges it itself. The list of its certificates, which any other system
//! gets, takes a tenth of a second to load there, for each client. A caller who
//! names the trusted certificates gets exactly those on every system.

use super::ClientBuildError;
use hyper_rustls::{ConfigBuilderExt as _, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::connect::HttpConnector;
use rustls::{
    ClientConfig,
    crypto::{CryptoProvider, aws_lc_rs},
};
use std::sync::Arc;

/// Each names certificates to trust in place of the system's.
const NAMED: [&str; 2] = ["SSL_CERT_FILE", "SSL_CERT_DIR"];

fn macos_judges(is_set: impl Fn(&str) -> bool) -> bool {
    cfg!(target_os = "macos") && !NAMED.into_iter().any(is_set)
}

fn provider() -> Arc<CryptoProvider> {
    CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(aws_lc_rs::default_provider()))
}

fn settings() -> Result<ClientConfig, ClientBuildError> {
    let builder =
        ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions()?;
    let builder = if macos_judges(|name| std::env::var_os(name).is_some()) {
        builder.try_with_platform_verifier()?
    } else {
        // The error would tell the caller's paths.
        builder
            .with_native_roots()
            .map_err(|_| "no certificate to trust could be loaded")?
    };
    Ok(builder.with_no_client_auth())
}

/// The connector of every GitHub client. A server whose certificate is refused
/// gets no request. When a judge can't be had, there is no connector.
pub(super) fn connector() -> Result<HttpsConnector<HttpConnector>, ClientBuildError> {
    Ok(HttpsConnectorBuilder::new()
        .with_tls_config(settings()?)
        .https_or_http()
        .enable_http1()
        .build())
}

#[cfg(test)]
mod tests;
