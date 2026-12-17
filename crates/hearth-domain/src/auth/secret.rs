//! Opaque secrets: refresh tokens and recovery codes.
//!
//! RECON_SPEC.md §12.1 calls for refresh tokens that are opaque, 256 bits of CSPRNG, and
//! **stored only as a SHA-256 hash**. This module is the only place a secret is minted or
//! hashed, so those properties hold by construction rather than by every call site
//! remembering them.
//!
//! # Why SHA-256 and not Argon2 here
//!
//! A password is low-entropy and human-chosen, so its hash must be deliberately slow to
//! resist offline guessing — that is [`super::password`]'s job. A refresh token is 256 bits
//! of uniform randomness: there is nothing to guess, so a slow hash buys no security and
//! would instead put a memory-hard computation on the hot path of every token refresh.
//! A fast cryptographic hash is the right primitive for a high-entropy secret.
//!
//! # Why hashed at all
//!
//! So that a database read — a backup, a log of a query, a SQL injection elsewhere — does
//! not hand over live sessions. The server never needs the token back, only to recognise it.

use rand::RngCore;
use sha2::Digest;
use subtle::ConstantTimeEq;

/// A freshly minted secret, in the one form that is ever shown to a client.
///
/// Deliberately not `Clone` and not `Debug`-printable: the plaintext exists for exactly as
/// long as it takes to put it in one response body.
pub struct Secret(String);

impl Secret {
    /// Mints 256 bits of CSPRNG, rendered as URL-safe base32 without padding.
    ///
    /// Base32 rather than base64 because the alphabet survives being copied out of a
    /// terminal, a log line, or a URL without escaping or case confusion.
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let encoded = base32::encode(base32::Alphabet::Rfc4648HexLower { padding: false }, &bytes);
        Self(encoded)
    }

    /// The plaintext, to be sent to the client exactly once.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The hash to store.
    #[must_use]
    pub fn hash(&self) -> SecretHash {
        SecretHash::of(&self.0)
    }
}

/// Keeps the plaintext out of logs even if someone derives or adds a `Debug` print.
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// A SHA-256 digest of a secret. This is what the database holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SecretHash([u8; 32]);

impl SecretHash {
    /// Hashes a presented secret, for comparison against a stored hash.
    #[must_use]
    pub fn of(presented: &str) -> Self {
        let mut hasher = sha2::Sha256::new();
        hasher.update(presented.as_bytes());
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Self(out)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Reads a hash back from storage.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, SecretError> {
        let arr: [u8; 32] = bytes.try_into().map_err(|_| SecretError::BadHashLength)?;
        Ok(Self(arr))
    }

    /// Constant-time equality.
    ///
    /// A byte-by-byte `==` would return early on the first differing byte, and the timing of
    /// that return leaks how much of a guess was correct. For a 256-bit random token the
    /// practical risk is slight, but the correct comparison costs nothing.
    #[must_use]
    pub fn verify(&self, presented: &str) -> bool {
        let candidate = Self::of(presented);
        self.0.ct_eq(&candidate.0).into()
    }
}

impl std::fmt::Debug for SecretHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The hash is not itself a credential, but printing it in full invites someone to
        // paste it into a comparison that is not constant-time.
        write!(f, "SecretHash({}…)", hex::encode(&self.0[..4]))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("stored hash is not 32 bytes")]
    BadHashLength,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn secrets_are_unique_and_long_enough() {
        let mut seen = HashSet::new();
        for _ in 0..1_000 {
            let s = Secret::generate();
            // 256 bits in base32 is 52 characters.
            assert_eq!(s.expose().len(), 52, "got {}", s.expose());
            assert!(
                seen.insert(s.expose().to_owned()),
                "collision in 1000 draws"
            );
        }
    }

    #[test]
    fn secrets_use_a_copy_safe_alphabet() {
        for _ in 0..100 {
            let s = Secret::generate();
            assert!(
                s.expose()
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "unexpected character in {}",
                s.expose()
            );
        }
    }

    #[test]
    fn hash_matches_only_the_right_secret() {
        let s = Secret::generate();
        let stored = s.hash();
        assert!(stored.verify(s.expose()));
        assert!(!stored.verify("wrong"));
        assert!(!stored.verify(Secret::generate().expose()));
    }

    #[test]
    fn hash_round_trips_through_storage() {
        let s = Secret::generate();
        let stored = s.hash();
        let read_back = SecretHash::from_slice(stored.as_bytes()).expect("32 bytes");
        assert_eq!(stored, read_back);
        assert!(read_back.verify(s.expose()));
    }

    #[test]
    fn short_stored_hash_is_rejected_not_truncated() {
        assert_eq!(
            SecretHash::from_slice(&[0u8; 16]),
            Err(SecretError::BadHashLength)
        );
        assert_eq!(
            SecretHash::from_slice(&[0u8; 33]),
            Err(SecretError::BadHashLength)
        );
    }

    #[test]
    fn plaintext_never_appears_in_debug_output() {
        // The guard against a secret reaching a log through a derived Debug impl.
        let s = Secret::generate();
        let rendered = format!("{s:?}");
        assert!(!rendered.contains(s.expose()), "{rendered}");
        assert_eq!(rendered, "Secret(<redacted>)");

        let h = s.hash();
        let rendered = format!("{h:?}");
        assert!(!rendered.contains(&hex::encode(h.as_bytes())), "{rendered}");
    }
}
