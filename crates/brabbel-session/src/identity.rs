//! The client's TLS identity (ADR 0008).

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use x509_parser::oid_registry::{
    OID_KEY_TYPE_EC_PUBLIC_KEY, OID_PKCS1_RSAENCRYPTION, OID_SIG_ED25519,
};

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
    #[error("wrong password")]
    WrongPassword,
    #[error("the file contains no private key")]
    NoKey,
    #[error("the file contains no certificate")]
    NoCertificate,
    #[error("invalid PKCS#12 data: {0}")]
    Pkcs12(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("the private key does not belong to the certificate")]
    KeyMismatch,
}

/// What the certificate says about its owner, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityDetails {
    pub common_name: Option<String>,
    pub key_type: KeyType,
    pub not_before: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyType {
    Rsa,
    Ecdsa,
    Ed25519,
    Other,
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

    /// Checks that the private key belongs to the certificate.
    pub fn verify(&self) -> Result<(), IdentityError> {
        let (certs, key) = self.rustls_parts()?;
        let key = rustls::crypto::ring::sign::any_supported_type(&key)
            .map_err(|e| IdentityError::Unsupported(e.to_string()))?;
        match rustls::sign::CertifiedKey::new(certs, key).keys_match() {
            Ok(()) => Ok(()),
            Err(rustls::Error::InconsistentKeys(_)) => Err(IdentityError::KeyMismatch),
            Err(e) => Err(IdentityError::Unsupported(e.to_string())),
        }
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

impl Identity {
    /// Reads a PEM file with a certificate and a private key. With several
    /// certificates the first one is the identity; the rest are dropped.
    pub fn from_pem(pem: &str) -> Result<Self, IdentityError> {
        let blocks = ::pem::parse_many(pem).map_err(|e| IdentityError::Pkcs12(e.to_string()))?;
        let cert = blocks
            .iter()
            .find(|b| b.tag() == "CERTIFICATE")
            .ok_or(IdentityError::NoCertificate)?;
        let key = blocks
            .iter()
            .find(|b| b.tag().ends_with("PRIVATE KEY"))
            .ok_or(IdentityError::NoKey)?;
        if key.tag() == "ENCRYPTED PRIVATE KEY" {
            return Err(IdentityError::Unsupported(
                "encrypted PEM private keys".into(),
            ));
        }
        let identity = Self {
            cert_pem: ::pem::encode(cert),
            key_pem: ::pem::encode(key),
        };
        identity.rustls_parts()?;
        Ok(identity)
    }

    /// Reads a PKCS#12 file, including the legacy encryption the official
    /// Mumble client writes. Only the leaf certificate is kept.
    pub fn from_pkcs12(der: &[u8], password: &str) -> Result<Self, IdentityError> {
        use p12_keystore::{KeyStore, Pkcs12ImportPolicy};
        let store = KeyStore::from_pkcs12(der, password, Pkcs12ImportPolicy::Relaxed)
            .map_err(pkcs12_error)?;
        let Some((_, chain)) = store.private_key_chain() else {
            return Err(IdentityError::NoKey);
        };
        let cert = chain.certs().first().ok_or(IdentityError::NoCertificate)?;
        let identity = Self {
            cert_pem: ::pem::encode(&::pem::Pem::new("CERTIFICATE", cert.as_der())),
            key_pem: ::pem::encode(&::pem::Pem::new("PRIVATE KEY", chain.key().as_der())),
        };
        identity.rustls_parts()?;
        Ok(identity)
    }

    /// Writes a PKCS#12 file with the legacy encryption (3DES, RC2, SHA-1)
    /// that every version of the official client can read.
    pub fn to_pkcs12(&self, password: &str) -> Result<Vec<u8>, IdentityError> {
        use p12_keystore::{
            Certificate, EncryptionAlgorithm, KeyStore, KeyStoreEntry, MacAlgorithm, PrivateKey,
            PrivateKeyChain,
        };
        let (certs, key) = self.rustls_parts()?;
        let PrivateKeyDer::Pkcs8(key) = key else {
            return Err(IdentityError::Unsupported(
                "exporting keys that are not PKCS#8".into(),
            ));
        };
        let leaf = certs.first().ok_or(IdentityError::NoCertificate)?;
        let key_id = Sha256::digest(leaf.as_ref())[..20].to_vec();
        let chain = PrivateKeyChain::new(
            key_id,
            PrivateKey::from_der(key.secret_pkcs8_der()).map_err(pkcs12_error)?,
            [Certificate::from_der(leaf.as_ref()).map_err(pkcs12_error)?],
        );
        let mut store = KeyStore::new();
        store.add_entry("brabbel", KeyStoreEntry::PrivateKeyChain(chain));
        store
            .writer(password)
            .encryption_algorithm(EncryptionAlgorithm::PbeWithShaAnd3KeyTripleDesCbc)
            .mac_algorithm(MacAlgorithm::HmacSha1)
            .write()
            .map_err(pkcs12_error)
    }

    /// Subject, key type and start of validity of the certificate.
    pub fn details(&self) -> Result<IdentityDetails, IdentityError> {
        let (certs, _) = self.rustls_parts()?;
        let der = certs.first().ok_or(IdentityError::NoCertificate)?;
        let (_, cert) = x509_parser::parse_x509_certificate(der.as_ref())
            .map_err(|e| IdentityError::Pkcs12(e.to_string()))?;
        let common_name = cert
            .subject()
            .iter_common_name()
            .next()
            .and_then(|cn| cn.as_str().ok())
            .map(str::to_owned);
        let algorithm = &cert.public_key().algorithm.algorithm;
        let key_type = if *algorithm == OID_PKCS1_RSAENCRYPTION {
            KeyType::Rsa
        } else if *algorithm == OID_KEY_TYPE_EC_PUBLIC_KEY {
            KeyType::Ecdsa
        } else if *algorithm == OID_SIG_ED25519 {
            KeyType::Ed25519
        } else {
            KeyType::Other
        };
        let secs = cert.validity().not_before.timestamp();
        let not_before = match u64::try_from(secs) {
            Ok(secs) => UNIX_EPOCH + Duration::from_secs(secs),
            Err(_) => UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs()),
        };
        Ok(IdentityDetails {
            common_name,
            key_type,
            not_before,
        })
    }
}

fn pkcs12_error(e: p12_keystore::error::Error) -> IdentityError {
    use p12_keystore::error::Error;
    match e {
        Error::MacError(_) | Error::UnpadError => IdentityError::WrongPassword,
        other => IdentityError::Pkcs12(other.to_string()),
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

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn legacy_pkcs12_with_empty_password_imports() {
        let id = Identity::from_pkcs12(&fixture("legacy-empty-password.p12"), "").unwrap();
        let details = id.details().unwrap();
        assert_eq!(details.key_type, KeyType::Rsa);
        assert_eq!(details.common_name.as_deref(), Some("Fixture 1"));
        let fingerprint = id.fingerprint().unwrap();
        assert_eq!(fingerprint.len(), 64);
        assert!(fingerprint.chars().all(|c| c.is_ascii_hexdigit()));
        id.rustls_parts().unwrap();
    }

    #[test]
    fn verify_accepts_matching_and_refuses_mismatched_keys() {
        let fixture_id = Identity::from_pkcs12(&fixture("legacy-empty-password.p12"), "").unwrap();
        fixture_id.verify().unwrap();
        Identity::generate("a").unwrap().verify().unwrap();
        let mixed = Identity {
            cert_pem: fixture_id.cert_pem.clone(),
            key_pem: Identity::generate("b").unwrap().key_pem,
        };
        assert!(matches!(mixed.verify(), Err(IdentityError::KeyMismatch)));
    }

    #[test]
    fn pkcs12_password_is_checked() {
        let der = fixture("legacy-secret.p12");
        assert!(matches!(
            Identity::from_pkcs12(&der, ""),
            Err(IdentityError::WrongPassword)
        ));
        assert!(Identity::from_pkcs12(&der, "secret").is_ok());
    }

    #[test]
    fn pkcs12_without_key_is_refused() {
        assert!(matches!(
            Identity::from_pkcs12(&fixture("cert-only.p12"), ""),
            Err(IdentityError::NoKey)
        ));
    }

    #[test]
    fn pkcs12_roundtrip() {
        let id = Identity::generate("roundtrip").unwrap();
        let der = id.to_pkcs12("pw").unwrap();
        let back = Identity::from_pkcs12(&der, "pw").unwrap();
        assert_eq!(back.fingerprint().unwrap(), id.fingerprint().unwrap());
        assert_eq!(back.details().unwrap().key_type, KeyType::Ecdsa);
        assert!(matches!(
            Identity::from_pkcs12(&der, "other"),
            Err(IdentityError::WrongPassword)
        ));
    }

    #[test]
    fn pem_with_two_certificates_uses_the_leaf_and_keeps_the_chain_out() {
        let pem = String::from_utf8(fixture("two-certs.pem")).unwrap();
        let id = Identity::from_pem(&pem).unwrap();
        let (certs, _) = id.rustls_parts().unwrap();
        assert_eq!(certs.len(), 1);
        assert_eq!(
            id.details().unwrap().common_name.as_deref(),
            Some("Fixture 1")
        );
    }

    #[test]
    fn pem_needs_certificate_and_key() {
        let id = Identity::generate("x").unwrap();
        assert!(matches!(
            Identity::from_pem(&id.cert_pem),
            Err(IdentityError::NoKey)
        ));
        assert!(matches!(
            Identity::from_pem(&id.key_pem),
            Err(IdentityError::NoCertificate)
        ));
    }

    #[test]
    fn garbage_is_refused() {
        assert!(matches!(
            Identity::from_pkcs12(b"not a p12", ""),
            Err(IdentityError::Pkcs12(_))
        ));
    }
}
