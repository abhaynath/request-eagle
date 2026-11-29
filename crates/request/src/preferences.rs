use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{ClientCertificate, ProxyPreferences};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HttpVersion {
    /// Negotiate the version; a Host override differing from the URL uses HTTP/1.1.
    #[default]
    Auto,
    Http1_1,
    Http2,
}

/// Stored defaults, applied when constructing a request executor.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct RequestPreferences {
    pub http_version: HttpVersion,
    /// Deadline through the complete response body, including pre-request scripts.
    /// Post-response scripts have their own limit. Zero disables this deadline.
    pub timeout_ms: u64,
    /// Maximum buffered response body in MiB (1,048,576 bytes). Zero is unlimited.
    pub max_response_size_mb: u64,
    /// Verify server certificates by default. False explicitly permits invalid certificates.
    pub ssl_certificate_verification: bool,
    pub proxy: ProxyPreferences,
    pub follow_all_redirects: bool,
    /// Keep the cookies that responses set and send them with later requests
    /// to the same sites. Applies to executors given a jar.
    pub cookie_jar: bool,
    /// A PEM file of certificate authorities trusted in addition to the system's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_certificates: Option<PathBuf>,
    /// Presented to the servers of their hosts when they ask for a certificate.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub client_certificates: Vec<ClientCertificate>,
}

impl RequestPreferences {
    /// The deadline for a request, applying its override when set. Zero
    /// disables the deadline.
    pub fn effective_timeout(&self, override_ms: Option<u64>) -> Option<Duration> {
        override_timeout(
            (self.timeout_ms != 0).then(|| Duration::from_millis(self.timeout_ms)),
            override_ms,
        )
    }
}

pub(crate) fn override_timeout(
    base: Option<Duration>,
    override_ms: Option<u64>,
) -> Option<Duration> {
    match override_ms {
        Some(0) => None,
        Some(ms) => Some(Duration::from_millis(ms)),
        None => base,
    }
}

/// Convert a MiB limit to bytes; zero means unlimited (`None`).
pub(crate) fn mib_to_usize(megabytes: u64) -> Option<usize> {
    (megabytes != 0)
        .then(|| usize::try_from(megabytes.saturating_mul(1024 * 1024)).unwrap_or(usize::MAX))
}

impl Default for RequestPreferences {
    fn default() -> Self {
        Self {
            http_version: HttpVersion::Auto,
            timeout_ms: 0,
            max_response_size_mb: 50,
            ssl_certificate_verification: true,
            proxy: ProxyPreferences::default(),
            follow_all_redirects: true,
            cookie_jar: true,
            ca_certificates: None,
            client_certificates: Vec::new(),
        }
    }
}
