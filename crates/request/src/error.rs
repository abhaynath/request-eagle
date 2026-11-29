use std::{error::Error as StdError, fmt, io, path::PathBuf, time::Duration};

use thiserror::Error;

use crate::ScriptReport;

const FALLBACK_TITLE: &str = "Request failed";

/// A user-facing explanation of a failed request.
///
/// Recognized transport failures lead with a short cause and recovery hint,
/// keeping the full diagnostic chain in `details` for inspection or copying.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorSummary {
    pub title: String,
    pub hint: String,
    pub details: Option<String>,
}

impl ErrorSummary {
    /// Summarize a saved failure message, such as one reopened from history.
    pub fn from_message(message: &str) -> Self {
        if let Some(duration) = message.strip_prefix("request timed out after ") {
            return Self::timeout(Some(duration.trim()), message.to_owned());
        }

        if message.starts_with("HTTP transport failed")
            || message.starts_with("could not read the HTTP response body")
        {
            let lower = strip_url_segment(message).to_ascii_lowercase();

            if let Some(kind) = match_patterns(&lower, PROXY_PATTERNS)
                .or_else(|| classify_transport_message(&lower))
            {
                return Self::classified(kind, message.to_owned());
            }
        }

        Self::fallback(message.to_owned())
    }

    fn classified(kind: FailureKind, details: String) -> Self {
        let (title, hint) = kind.summary();

        Self {
            title: title.into(),
            hint: hint.into(),
            details: Some(details),
        }
    }

    fn timeout(duration: Option<&str>, details: String) -> Self {
        let (title, default_hint) = FailureKind::TimedOut.summary();
        let hint = match duration.filter(|d| !d.is_empty()) {
            Some(duration) => format!(
                "The server did not respond within {duration}. Check that it is reachable, or increase Request timeout in Settings."
            ),
            None => default_hint.into(),
        };

        Self {
            title: title.into(),
            hint,
            details: Some(details),
        }
    }

    fn fallback(message: String) -> Self {
        Self {
            title: FALLBACK_TITLE.into(),
            hint: message,
            details: None,
        }
    }
}

/// A request that did not complete, with the reports of the scripts that ran
/// before it stopped. A pre-request script that failed or skipped the request
/// reports last.
#[derive(Debug)]
pub struct ExecutionFailure {
    pub error: ExecutionError,
    pub scripts: Vec<ScriptReport>,
}

#[derive(Debug, Error)]
pub enum ExecutionError {
    #[error("Request skipped: {reason}")]
    Skipped { reason: String },
    #[error("pre-request script failed: {message}")]
    Script { message: String },
    #[error("{0}")]
    Variables(String),
    /// The request's authorization could not be added.
    #[error("{0}")]
    Auth(String),

    #[error("request timed out after {timeout:?}")]
    Timeout { timeout: Duration },
    #[error("response body exceeds the {limit_bytes}-byte limit")]
    ResponseTooLarge { limit_bytes: u64 },
    #[error("maximum response size is too large")]
    InvalidResponseLimit,

    #[error("invalid proxy settings: {0}")]
    InvalidProxy(&'static str),
    #[error("could not initialize the HTTP client: {0}")]
    Client(#[source] reqwest::Error),
    /// A certificate from Settings could not be used.
    #[error("{0}")]
    Certificate(String),

    #[error("invalid request URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    #[error("unsupported URL scheme: {0}; expected http or https")]
    UnsupportedScheme(String),
    #[error("unsupported URL scheme: {0}; expected ws or wss")]
    UnsupportedWebSocketScheme(String),
    #[error("the server did not accept the WebSocket connection: {status}")]
    WebSocketRejected {
        status: http_client::http::StatusCode,
    },
    #[error(
        "the server answered the WebSocket handshake with a Sec-WebSocket-Accept that does not match the request"
    )]
    WebSocketAccept,
    #[error("WebSocket connection failed: {0}")]
    WebSocket(#[source] tokio_tungstenite::tungstenite::Error),

    #[error("invalid HTTP request: {0}")]
    InvalidRequest(#[from] http_client::http::Error),
    #[error(
        "invalid Host header: expected a hostname and optional port (example.com:443). Use User-Agent for a client name/version"
    )]
    InvalidHost,
    #[error("multiple Host headers: keep only one, or remove them to use the URL's host")]
    MultipleHosts,
    #[error(
        "a custom Host that differs from the URL is not supported with forced HTTP/2. Choose Auto or HTTP/1.1 in request settings"
    )]
    Http2HostOverride,
    #[error("HTTP transport failed: {0:#}")]
    Transport(#[source] anyhow::Error),

    #[error("choose a file to send for {0}")]
    MissingFile(String),
    #[error("could not read {}: {source}", path.display())]
    BodyFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not read the HTTP response body: {0}")]
    ReadBody(#[source] io::Error),
    #[error("could not decode the gzip response body: {0}")]
    DecodeBody(#[source] io::Error),
}

impl ExecutionError {
    /// The message without the address the request was sent to. Once
    /// resolved, an address can hold secrets, such as a token in its query.
    pub fn message_without_url(&self) -> String {
        let message = self.to_string();
        let url = match self {
            Self::Transport(error) => error
                .chain()
                .find_map(|error| error.downcast_ref::<reqwest::Error>())
                .and_then(reqwest::Error::url),
            _ => None,
        };

        match url {
            Some(url) => message.replace(&format!(" for url ({url})"), ""),
            None => message,
        }
    }

    /// A readable summary of the failure, with the full diagnostic chain kept
    /// separately when a transport error is classified.
    pub fn summary(&self) -> ErrorSummary {
        match self {
            Self::Timeout { timeout } => {
                ErrorSummary::timeout(Some(&format!("{timeout:?}")), self.to_string())
            }
            Self::Transport(error) => classify_summary(
                error.as_ref(),
                self.to_string(),
                Some(self.message_without_url()),
            ),
            Self::ReadBody(error) => classify_summary(error, self.to_string(), None),
            _ => ErrorSummary::fallback(self.to_string()),
        }
    }
}

fn classify_summary(
    root: &(dyn StdError + 'static),
    raw: String,
    sanitized_source: Option<String>,
) -> ErrorSummary {
    let source = sanitized_source.as_deref().unwrap_or(&raw);

    match classify_error_chain(root, &strip_url_segment(source)) {
        Some(kind) => ErrorSummary::classified(kind, raw),
        None => ErrorSummary::fallback(raw),
    }
}

macro_rules! failure_kinds {
    ($($variant:ident => ($title:literal, $hint:literal),)+) => {
        #[derive(Clone, Copy)]
        enum FailureKind { $($variant,)+ }

        impl FailureKind {
            fn summary(self) -> (&'static str, &'static str) {
                match self {
                    $(Self::$variant => ($title, $hint),)+
                }
            }
        }
    };
}

failure_kinds! {
    TimedOut => ("Request timed out", "The server did not respond in time. Check that it is reachable, or increase Request timeout in Settings."),
    CertificateExpired => ("Certificate expired", "The server's TLS certificate has expired. Renew the certificate on the server or check the system clock."),
    CertificateNotValidYet => ("Certificate not valid yet", "The server's TLS certificate is not valid yet. Check the system clock or the certificate's validity dates."),
    CertificateNameMismatch => ("Certificate name mismatch", "The server's TLS certificate does not match this hostname. Check the URL hostname or the server's certificate."),
    CertificateRevoked => ("Certificate revoked", "The server's TLS certificate has been revoked. Replace the certificate on the server before connecting."),
    CertificateNotTrusted => ("Certificate not trusted", "The server's TLS certificate is issued by an untrusted authority. Add its CA certificate in Settings, or turn off verification in this request's Settings tab."),
    NoServerCertificate => ("No server certificate", "The server did not send a TLS certificate. Check the server's TLS configuration and URL."),
    InvalidServerCertificate => ("Invalid server certificate", "The server's TLS certificate could not be verified. Check the server's certificate chain and TLS configuration."),
    TlsInvalidResponse => ("TLS handshake failed", "The server did not return a valid TLS response. Check the URL scheme, port, and server TLS configuration."),
    TlsHandshakeFailed => ("TLS handshake failed", "Could not complete a secure TLS handshake. Check the URL scheme, port, and TLS or client certificate settings."),
    ConnectionRefused => ("Connection refused", "No service accepted the connection. Check that the server is running and that the host and port are right."),
    ConnectionReset => ("Connection reset", "The server closed the connection unexpectedly. Check the server logs or try sending the request again."),
    ConnectionClosed => ("Connection closed", "The server closed the connection before finishing the response. Check the server logs or whether it expects HTTPS."),
    NetworkUnreachable => ("Network unreachable", "No network route to the server is available. Check your internet connection, VPN, or proxy settings."),
    HostUnreachable => ("Host unreachable", "Could not reach the server. Check the host address, your network connection, or VPN settings."),
    ProxyAuthRequired => ("Proxy authentication required", "The proxy rejected the connection because credentials are missing or invalid. Check Proxy in Settings."),
    ProxyConnectionFailed => ("Proxy connection failed", "Could not tunnel through the proxy. Check your proxy address, port, and credentials in Settings."),
    HostNotFound => ("Host not found", "Could not resolve the hostname. Check the spelling in the URL and your network or DNS settings."),
    TooManyRedirects => ("Too many redirects", "The server redirected too many times. Check the URL, or turn off Follow redirects in request settings."),
    ConnectionFailed => ("Connection failed", "Could not connect to the server. Check the URL, your network connection, and proxy settings."),
}

use FailureKind::*;

const PROXY_PATTERNS: &[(&str, FailureKind)] = &[
    ("proxy authentication required", ProxyAuthRequired),
    ("unsuccessful tunnel", ProxyConnectionFailed),
    ("unexpected eof while tunneling", ProxyConnectionFailed),
    ("proxy headers too long for tunnel", ProxyConnectionFailed),
];

const TRANSPORT_BEFORE_PEER_CERT: &[(&str, FailureKind)] = &[
    ("connection refused", ConnectionRefused),
    ("actively refused", ConnectionRefused),
    ("dns error", HostNotFound),
    ("failed to lookup address", HostNotFound),
    ("name or service not known", HostNotFound),
    ("nodename nor servname", HostNotFound),
    ("no such host", HostNotFound),
    ("temporary failure in name resolution", HostNotFound),
    ("timed out", TimedOut),
    ("timeout elapsed", TimedOut),
];

const TRANSPORT_AFTER_PEER_CERT: &[(&str, FailureKind)] = &[
    ("not valid for name", CertificateNameMismatch),
    ("notvalidforname", CertificateNameMismatch),
    ("certificate expired", CertificateExpired),
    ("certificate not valid yet", CertificateNotValidYet),
    ("unknownissuer", CertificateNotTrusted),
    ("unknown issuer", CertificateNotTrusted),
    ("self-signed certificate", CertificateNotTrusted),
    ("self signed certificate", CertificateNotTrusted),
    (
        "unable to verify the first certificate",
        CertificateNotTrusted,
    ),
    ("peer sent no certificates", NoServerCertificate),
    (
        "invalid certificate revocation list",
        InvalidServerCertificate,
    ),
    ("certificate verify failed", InvalidServerCertificate),
    ("invalidcontenttype", TlsInvalidResponse),
    ("invalid content type", TlsInvalidResponse),
    ("corrupt message", TlsHandshakeFailed),
    ("fatal alert", TlsHandshakeFailed),
    ("unexpected handshake", TlsHandshakeFailed),
    ("handshake not complete", TlsHandshakeFailed),
    ("peer is incompatible", TlsHandshakeFailed),
    ("tls handshake", TlsHandshakeFailed),
    ("ssl handshake", TlsHandshakeFailed),
    ("network is unreachable", NetworkUnreachable),
    ("network unreachable", NetworkUnreachable),
    ("no route to host", HostUnreachable),
    ("host is unreachable", HostUnreachable),
    ("host unreachable", HostUnreachable),
    ("connection reset", ConnectionReset),
    ("forcibly closed", ConnectionReset),
    ("connection aborted", ConnectionReset),
    ("broken pipe", ConnectionReset),
    (
        "connection closed before message completed",
        ConnectionClosed,
    ),
    ("incomplete message", ConnectionClosed),
    ("unexpected eof", ConnectionClosed),
    ("unexpected end of file", ConnectionClosed),
    ("too many redirects", TooManyRedirects),
    ("client error (connect)", ConnectionFailed),
    ("tcp connect error", ConnectionFailed),
];

const PEER_CERT_PATTERNS: &[(&str, bool, FailureKind)] = &[
    (
        "certificate not valid for name",
        false,
        CertificateNameMismatch,
    ),
    ("notvalidforname", true, CertificateNameMismatch),
    ("certificate expired", false, CertificateExpired),
    ("expired", true, CertificateExpired),
    ("certificate not valid yet", false, CertificateNotValidYet),
    ("notvalidyet", true, CertificateNotValidYet),
    ("revoked", true, CertificateRevoked),
    ("unknownissuer", true, CertificateNotTrusted),
];

/// Inspect typed causes in an error chain first so classification works across
/// operating systems and locales, then fall back to sanitized diagnostic text.
fn classify_error_chain(root: &(dyn StdError + 'static), sanitized: &str) -> Option<FailureKind> {
    let lower = sanitized.to_ascii_lowercase();
    let has_reqwest = |pred: fn(&reqwest::Error) -> bool| {
        error_chain(root).any(|error| error.downcast_ref::<reqwest::Error>().is_some_and(pred))
    };

    match_patterns(&lower, PROXY_PATTERNS)
        .or_else(|| {
            error_chain(root)
                .find_map(find_rustls_error)
                .map(classify_rustls_error)
        })
        .or_else(|| {
            let timed_out = has_reqwest(reqwest::Error::is_timeout)
                || error_chain(root).any(|error| {
                    error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|io| io.kind() == io::ErrorKind::TimedOut)
                });
            timed_out.then_some(TimedOut)
        })
        .or_else(|| {
            error_chain(root)
                .filter_map(|error| error.downcast_ref::<io::Error>())
                .find_map(|io| classify_io_kind(io.kind()))
        })
        .or_else(|| classify_transport_message(&lower))
        .or_else(|| has_reqwest(reqwest::Error::is_connect).then_some(ConnectionFailed))
}

pub(crate) fn error_chain<'a>(
    root: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(root), |error| (*error).source())
}

pub(crate) fn find_rustls_error<'a>(
    error: &'a (dyn StdError + 'static),
) -> Option<&'a rustls::Error> {
    error.downcast_ref::<rustls::Error>().or_else(|| {
        error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    })
}

fn classify_rustls_error(error: &rustls::Error) -> FailureKind {
    use rustls::{CertificateError as Cert, Error as Tls, InvalidMessage};

    match error {
        Tls::InvalidCertificate(Cert::Expired | Cert::ExpiredContext { .. }) => CertificateExpired,
        Tls::InvalidCertificate(Cert::NotValidYet | Cert::NotValidYetContext { .. }) => {
            CertificateNotValidYet
        }
        Tls::InvalidCertificate(Cert::NotValidForName | Cert::NotValidForNameContext { .. }) => {
            CertificateNameMismatch
        }
        Tls::InvalidCertificate(Cert::Revoked) => CertificateRevoked,
        Tls::InvalidCertificate(Cert::UnknownIssuer) => CertificateNotTrusted,
        Tls::NoCertificatesPresented => NoServerCertificate,
        Tls::InvalidCertificate(_) | Tls::InvalidCertRevocationList(_) => InvalidServerCertificate,
        Tls::InvalidMessage(InvalidMessage::InvalidContentType) => TlsInvalidResponse,
        _ => TlsHandshakeFailed,
    }
}

fn classify_io_kind(kind: io::ErrorKind) -> Option<FailureKind> {
    use io::ErrorKind as Io;

    Some(match kind {
        Io::ConnectionRefused => ConnectionRefused,
        Io::ConnectionReset | Io::ConnectionAborted | Io::BrokenPipe => ConnectionReset,
        Io::UnexpectedEof => ConnectionClosed,
        Io::NetworkUnreachable => NetworkUnreachable,
        Io::HostUnreachable | Io::AddrNotAvailable => HostUnreachable,
        _ => return None,
    })
}

fn match_patterns(lower: &str, patterns: &[(&str, FailureKind)]) -> Option<FailureKind> {
    patterns
        .iter()
        .find(|(needle, _)| lower.contains(needle))
        .map(|(_, kind)| *kind)
}

fn classify_transport_message(lower: &str) -> Option<FailureKind> {
    if let Some(kind) = match_patterns(lower, TRANSPORT_BEFORE_PEER_CERT) {
        return Some(kind);
    }

    if let Some((_, peer_cert)) = lower.split_once("invalid peer certificate:") {
        return Some(classify_peer_certificate_detail(peer_cert.trim_start()));
    }

    match_patterns(lower, TRANSPORT_AFTER_PEER_CERT)
}

/// Match the leading rustls `CertificateError` cause right after
/// `invalid peer certificate:` so hostnames or context details cannot
/// override the actual verification error.
fn classify_peer_certificate_detail(detail: &str) -> FailureKind {
    PEER_CERT_PATTERNS
        .iter()
        .find(|(pattern, is_token, _)| {
            if *is_token {
                starts_with_token(detail, pattern)
            } else {
                detail.starts_with(pattern)
            }
        })
        .map_or(InvalidServerCertificate, |(_, _, kind)| *kind)
}

fn starts_with_token(text: &str, token: &str) -> bool {
    text.strip_prefix(token)
        .is_some_and(|rest| rest.chars().next().is_none_or(|ch| !ch.is_alphanumeric()))
}

/// Remove ` for url (...)` clauses before text matching so path or query words
/// in the request URL cannot affect error classification.
fn strip_url_segment(message: &str) -> String {
    const MARKER: &str = " for url (";
    let mut text = message.to_owned();

    while let Some(start) = text.find(MARKER) {
        let content_start = start + MARKER.len();
        let rest = &text[content_start..];

        // Encoded URLs never contain spaces, so `): ` marks the exact end of
        // reqwest's URL clause even when the URL itself contains parentheses.
        if let Some(end) = rest.find("): ") {
            text.replace_range(start..content_start + end + 1, "");
        } else if rest.ends_with(')') {
            text.truncate(start);
        } else {
            break;
        }
    }

    text
}

/// A failure without script reports.
impl From<ExecutionError> for ExecutionFailure {
    fn from(error: ExecutionError) -> Self {
        Self {
            error,
            scripts: Vec::new(),
        }
    }
}

/// The error's message, without the scripts' reports.
impl fmt::Display for ExecutionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl StdError for ExecutionFailure {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.error.source()
    }
}
