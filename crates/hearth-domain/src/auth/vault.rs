//! Encryption for secrets that must be recoverable in plaintext.
//!
//! A password is verified, never recovered, so it is hashed ([`super::password`]). A TOTP
//! shared secret is different: the server must reproduce it on every sign-in to compute the
//! expected code, so it cannot be hashed. It is encrypted instead.
//!
//! XChaCha20-Poly1305. The 192-bit nonce is the reason for the X variant: random nonces of
//! that width will not collide in practice, so there is no counter to keep and no risk of
//! nonce reuse across restarts or replicas — which, with a 96-bit nonce, would be a real
//! operational hazard and a catastrophic one cryptographically.
//!
//! # What this is and is not
//!
//! This is encryption at rest against a database leak: a stolen dump, a backup, a replica. It
//! is **not** protection against a compromised application server, which necessarily holds
//! the key. RECON_SPEC.md §12.5 says the same thing about chat content and the product will
//! say it plainly rather than implying otherwise.
//!
//! "Envelope" in §12.1 means the long-term key should live in a KMS and wrap a per-record
//! data key. This implements the inner layer with a single configured key; the outer KMS
//! layer is deferred, and [`VaultKey::from_base64`] is the seam where it attaches.

use chacha20poly1305::aead::{Aead, KeyInit, OsRng};
use chacha20poly1305::{AeadCore, XChaCha20Poly1305, XNonce};

/// The symmetric key.
pub struct VaultKey {
    cipher: XChaCha20Poly1305,
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(<redacted>)")
    }
}

impl VaultKey {
    /// Generates a key. Development and tests only — a generated key means every secret
    /// encrypted under it becomes unreadable at restart.
    #[must_use]
    pub fn generate() -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(&XChaCha20Poly1305::generate_key(&mut OsRng)),
        }
    }

    /// Loads a 32-byte key from standard base64.
    pub fn from_base64(encoded: &str) -> Result<Self, VaultError> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|_| VaultError::BadKey)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() != 32 {
            return Err(VaultError::BadKey);
        }
        Ok(Self {
            cipher: XChaCha20Poly1305::new(bytes.into()),
        })
    }

    /// Encrypts, prefixing the 24-byte nonce to the ciphertext.
    ///
    /// Storing the nonce with the ciphertext rather than in its own column keeps them
    /// impossible to separate: a schema that can hold one without the other invites a
    /// migration that loses the pairing.
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, VaultError> {
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = self
            .cipher
            .encrypt(&nonce, plaintext)
            .map_err(|_| VaultError::SealFailed)?;
        let mut out = Vec::with_capacity(nonce.len() + ciphertext.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decrypts a value produced by [`Self::seal`].
    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, VaultError> {
        if sealed.len() < 24 {
            return Err(VaultError::OpenFailed);
        }
        let (nonce, ciphertext) = sealed.split_at(24);
        self.cipher
            .decrypt(XNonce::from_slice(nonce), ciphertext)
            .map_err(|_| VaultError::OpenFailed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("vault key must be 32 bytes of base64")]
    BadKey,
    #[error("encryption failed")]
    SealFailed,
    #[error("decryption failed")]
    OpenFailed,
}

impl From<VaultError> for crate::error::DomainError {
    fn from(_: VaultError) -> Self {
        // Never surfaced in detail: which of these failed is information about our key
        // management, not about the caller's request.
        Self::new(crate::error::ErrorCode::Internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let key = VaultKey::generate();
        let secret = b"a totp shared secret";
        let sealed = key.seal(secret).expect("seal");
        assert_eq!(key.open(&sealed).expect("open"), secret);
    }

    #[test]
    fn ciphertext_does_not_contain_the_plaintext() {
        let key = VaultKey::generate();
        let secret = b"recognisable-plaintext";
        let sealed = key.seal(secret).expect("seal");
        assert!(
            !sealed.windows(secret.len()).any(|w| w == secret),
            "plaintext visible in ciphertext"
        );
    }

    #[test]
    fn encrypting_twice_gives_different_ciphertext() {
        // Random nonce per call. Equal ciphertexts would reveal that two accounts share a
        // secret, and would mean a nonce was reused.
        let key = VaultKey::generate();
        let a = key.seal(b"same").expect("a");
        let b = key.seal(b"same").expect("b");
        assert_ne!(a, b);
        assert_eq!(key.open(&a).expect("a"), key.open(&b).expect("b"));
    }

    #[test]
    fn another_key_cannot_open_it() {
        let sealed = VaultKey::generate().seal(b"secret").expect("seal");
        assert_eq!(
            VaultKey::generate().open(&sealed),
            Err(VaultError::OpenFailed)
        );
    }

    #[test]
    fn tampering_is_detected() {
        // The Poly1305 tag earning its keep: a modified ciphertext must fail, not decrypt to
        // something else.
        let key = VaultKey::generate();
        let mut sealed = key.seal(b"secret").expect("seal");
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert_eq!(key.open(&sealed), Err(VaultError::OpenFailed));

        let mut nonce_tampered = key.seal(b"secret").expect("seal");
        nonce_tampered[0] ^= 0x01;
        assert_eq!(key.open(&nonce_tampered), Err(VaultError::OpenFailed));
    }

    #[test]
    fn truncated_input_is_rejected_without_panicking() {
        let key = VaultKey::generate();
        for len in [0usize, 1, 23, 24] {
            assert_eq!(key.open(&vec![0u8; len]), Err(VaultError::OpenFailed));
        }
    }

    #[test]
    fn keys_load_from_base64_and_reject_wrong_sizes() {
        use base64::Engine as _;
        let raw = [7u8; 32];
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        let key = VaultKey::from_base64(&encoded).expect("load");
        let sealed = key.seal(b"x").expect("seal");
        // A second key loaded from the same material must open it: the key, not the object,
        // is what matters.
        assert_eq!(
            VaultKey::from_base64(&encoded)
                .expect("reload")
                .open(&sealed)
                .expect("open"),
            b"x"
        );
        assert_eq!(
            VaultKey::from_base64("not base64!").unwrap_err(),
            VaultError::BadKey
        );
        assert_eq!(
            VaultKey::from_bytes(&[0u8; 16]).unwrap_err(),
            VaultError::BadKey
        );
    }

    #[test]
    fn key_is_not_printed() {
        assert_eq!(
            format!("{:?}", VaultKey::generate()),
            "VaultKey(<redacted>)"
        );
    }
}
