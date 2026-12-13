use brabbel_protocol::DecodeError;
use brabbel_protocol::tcp::reject::RejectType;

use crate::tls::{Fingerprint, TlsSetupError};

/// Why a session ended or could not be established.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum SessionError {
    #[error("could not resolve {0}")]
    Resolve(String),
    #[error("could not connect: {0}")]
    Connect(String),
    #[error("connection timed out")]
    Timeout,
    #[error("TLS setup failed: {0}")]
    TlsSetup(String),
    #[error("TLS handshake failed: {0}")]
    Tls(String),
    /// The server certificate is neither publicly trusted nor pinned. The UI
    /// should ask the user and reconnect with `pinned_fingerprint` set.
    #[error("the server certificate is not trusted")]
    UntrustedCertificate {
        fingerprint: Fingerprint,
        /// The previously accepted fingerprint, if the certificate changed.
        pinned: Option<Fingerprint>,
    },
    #[error("server version {0} is too old, brabbel needs 1.5 or newer")]
    ServerTooOld(String),
    #[error("rejected by server: {reason}")]
    Rejected { kind: RejectType, reason: String },
    #[error("kicked{}{}", by.as_ref().map(|b| format!(" by {b}")).unwrap_or_default(), reason.as_ref().map(|r| format!(": {r}")).unwrap_or_default())]
    Kicked {
        by: Option<String>,
        reason: Option<String>,
        ban: bool,
    },
    #[error("connection lost: {0}")]
    ConnectionLost(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}

impl From<TlsSetupError> for SessionError {
    fn from(err: TlsSetupError) -> Self {
        Self::TlsSetup(err.to_string())
    }
}

impl From<DecodeError> for SessionError {
    fn from(err: DecodeError) -> Self {
        match err {
            DecodeError::Io(io) => Self::ConnectionLost(io.to_string()),
            other => Self::Protocol(other.to_string()),
        }
    }
}
