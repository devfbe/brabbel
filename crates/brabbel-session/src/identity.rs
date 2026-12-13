//! The client's TLS identity (ADR 0008).

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};

/// A client certificate and its private key, both PEM encoded.
#[derive(Clone)]
pub struct Identity {
    pub cert_pem: String,
    pub key_pem: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity").finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("could not generate certificate: {0}")]
    Generate(#[from] rcgen::Error),
    #[error("invalid PEM data: {0}")]
    Pem(#[from] rustls::pki_types::pem::Error),
}

impl Identity {
    /// Generates a self-signed ECDSA P-256 certificate with `name` as common name.
    pub fn generate(name: &str) -> Result<Self, IdentityError> {
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        params.not_after = rcgen::date_time_ymd(2100, 1, 1);
        let cert = params.self_signed(&key)?;
        Ok(Self {
            cert_pem: cert.pem(),
            key_pem: key.serialize_pem(),
        })
    }

    pub(crate) fn rustls_parts(
        &self,
    ) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), IdentityError> {
        let certs = CertificateDer::pem_slice_iter(self.cert_pem.as_bytes())
            .collect::<Result<Vec<_>, _>>()?;
        let key = PrivateKeyDer::from_pem_slice(self.key_pem.as_bytes())?;
        Ok((certs, key))
    }

    /// SHA-256 fingerprint of the certificate, as lowercase hex.
    pub fn fingerprint(&self) -> Result<String, IdentityError> {
        let (certs, _) = self.rustls_parts()?;
        Ok(certs
            .first()
            .map(|c| hex::encode(Sha256::digest(c.as_ref())))
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_identity_parses() {
        let id = Identity::generate("brabbel test").unwrap();
        let (certs, _key) = id.rustls_parts().unwrap();
        assert_eq!(certs.len(), 1);
        assert_eq!(id.fingerprint().unwrap().len(), 64);
    }
}
