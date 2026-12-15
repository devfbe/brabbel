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
    /// The connection broke during the TLS handshake (reset, EOF, timeout),
    /// as opposed to the peer rejecting it.
    #[error("TLS handshake interrupted: {0}")]
    TlsIo(String),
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

impl SessionError {
    /// Whether retrying the same connection later may succeed.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::ConnectionLost(_)
                | Self::Timeout
                | Self::Connect(_)
                | Self::Resolve(_)
                | Self::TlsIo(_)
        )
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_errors() {
        let s = || "x".to_string();
        assert!(SessionError::ConnectionLost(s()).is_transient());
        assert!(SessionError::Timeout.is_transient());
        assert!(SessionError::Connect(s()).is_transient());
        assert!(SessionError::Resolve(s()).is_transient());
        assert!(SessionError::TlsIo(s()).is_transient());

        assert!(!SessionError::Tls(s()).is_transient());
        assert!(!SessionError::TlsSetup(s()).is_transient());
        assert!(!SessionError::Protocol(s()).is_transient());
        for ban in [false, true] {
            let kicked = SessionError::Kicked {
                by: None,
                reason: None,
                ban,
            };
            assert!(!kicked.is_transient());
        }
        let rejected = SessionError::Rejected {
            kind: RejectType::None,
            reason: s(),
        };
        assert!(!rejected.is_transient());
        let untrusted = SessionError::UntrustedCertificate {
            fingerprint: [0u8; 32],
            pinned: None,
        };
        assert!(!untrusted.is_transient());
        assert!(!SessionError::ServerTooOld(s()).is_transient());
    }
}
