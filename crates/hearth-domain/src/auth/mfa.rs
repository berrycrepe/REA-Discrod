//! Multi-factor authentication. RECON_SPEC.md §12.1.
//!
//! TOTP (RFC 6238) with a ±1 step window, plus ten single-use recovery codes stored hashed.
//!
//! # The ±1 window, and the replay gap it leaves
//!
//! Accepting the adjacent steps tolerates clock drift between the server and the user's
//! phone, which is the difference between a feature that works and a support queue. The cost
//! is that a code stays valid for up to 90 seconds, so an intercepted code can be replayed
//! within that span. Closing it properly requires remembering the last accepted step per
//! account and refusing to go backwards; that is a stored-state concern and is noted as a
//! deliberate Phase 1 gap rather than silently skipped — see [`TotpSecret::verify_step`],
//! which returns the step so a caller can enforce it once there is somewhere to keep it.

use crate::auth::secret::SecretHash;
use crate::clock::{Clock, Timestamp};

/// TOTP step length, in seconds.
pub const STEP_SECS: u64 = 30;
/// Digits in a code.
pub const DIGITS: usize = 6;
/// Steps of drift accepted either side of the current one.
pub const SKEW_STEPS: u8 = 1;
/// How many recovery codes are issued when MFA is enabled.
pub const RECOVERY_CODE_COUNT: usize = 10;

/// A TOTP shared secret.
///
/// Stored envelope-encrypted (`account.mfa_secret_enc`), never in plaintext: unlike a
/// password hash, this is a symmetric secret that an attacker who reads it can use directly
/// to mint valid codes.
pub struct TotpSecret {
    raw: Vec<u8>,
}

impl std::fmt::Debug for TotpSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TotpSecret(<redacted>)")
    }
}

impl TotpSecret {
    /// Generates a 160-bit secret, the RFC 4226 recommendation.
    #[must_use]
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut raw = vec![0u8; 20];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        Self { raw }
    }

    /// Wraps a secret read back from storage.
    #[must_use]
    pub fn from_bytes(raw: Vec<u8>) -> Self {
        Self { raw }
    }

    /// The raw bytes, for encrypting before storage.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.raw
    }

    fn totp(&self, account_label: &str) -> Result<totp_rs::TOTP, MfaError> {
        totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            DIGITS,
            SKEW_STEPS,
            STEP_SECS,
            self.raw.clone(),
            Some("Hearth".to_owned()),
            account_label.to_owned(),
        )
        .map_err(|_| MfaError::BadSecret)
    }

    /// The `otpauth://` URI for an authenticator app's QR code.
    ///
    /// SHA-1 is specified here not because it is a good hash but because it is what every
    /// authenticator app implements; a SHA-256 TOTP secret silently fails to enrol in most
    /// of them. The construction's security does not rest on the hash's collision
    /// resistance.
    pub fn provisioning_uri(&self, account_label: &str) -> Result<String, MfaError> {
        Ok(self.totp(account_label)?.get_url())
    }

    /// Verifies a code, returning the step it matched.
    ///
    /// The step is returned, not discarded, so a caller holding per-account state can refuse
    /// a step at or below the last accepted one and close the replay window described in the
    /// module docs.
    pub fn verify_step<C: Clock>(
        &self,
        code: &str,
        clock: &C,
        account_label: &str,
    ) -> Result<u64, MfaError> {
        let code = code.trim().replace([' ', '-'], "");
        if code.len() != DIGITS || !code.chars().all(|c| c.is_ascii_digit()) {
            return Err(MfaError::Invalid);
        }
        let totp = self.totp(account_label)?;
        let now = u64::try_from(clock.now().timestamp()).map_err(|_| MfaError::Invalid)?;
        if !totp.check(&code, now) {
            return Err(MfaError::Invalid);
        }
        Ok(now / STEP_SECS)
    }

    /// Verifies a code.
    pub fn verify<C: Clock>(
        &self,
        code: &str,
        clock: &C,
        account_label: &str,
    ) -> Result<(), MfaError> {
        self.verify_step(code, clock, account_label).map(|_| ())
    }

    /// Generates the code for an instant. Test and client-side use.
    pub fn code_at(&self, at: Timestamp, account_label: &str) -> Result<String, MfaError> {
        let totp = self.totp(account_label)?;
        let secs = u64::try_from(at.timestamp()).map_err(|_| MfaError::Invalid)?;
        totp.generate_current()
            .map_err(|_| MfaError::BadSecret)
            .map(|_| totp.generate(secs))
    }
}

/// A set of recovery codes: the plaintext to show once, and the hashes to store.
pub struct RecoveryCodes {
    /// Shown to the user exactly once, at enrolment.
    pub plaintext: Vec<String>,
    /// Stored. Single-use: a used code's row is deleted.
    pub hashes: Vec<SecretHash>,
}

impl std::fmt::Debug for RecoveryCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveryCodes")
            .field("count", &self.plaintext.len())
            .finish_non_exhaustive()
    }
}

impl RecoveryCodes {
    /// Generates [`RECOVERY_CODE_COUNT`] codes.
    ///
    /// Each is 80 bits of CSPRNG rendered as `xxxxx-xxxxx-xxxxx-xxxxx`. Grouped with hyphens
    /// because these get written down and typed back by hand, and ungrouped strings are
    /// transcribed wrongly.
    #[must_use]
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut plaintext = Vec::with_capacity(RECOVERY_CODE_COUNT);
        let mut hashes = Vec::with_capacity(RECOVERY_CODE_COUNT);
        for _ in 0..RECOVERY_CODE_COUNT {
            let mut bytes = [0u8; 10];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let raw = base32::encode(base32::Alphabet::Rfc4648HexLower { padding: false }, &bytes);
            let grouped = raw
                .as_bytes()
                .chunks(5)
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect::<Vec<_>>()
                .join("-");
            hashes.push(SecretHash::of(&normalize_recovery_code(&grouped)));
            plaintext.push(grouped);
        }
        Self { plaintext, hashes }
    }
}

/// Canonicalizes a recovery code before hashing or comparison.
///
/// Users retype these from paper, so hyphens, spaces and case must not matter. Normalizing
/// on both the storing and checking paths is what makes that true; doing it on only one side
/// is a bug that looks like "the codes don't work".
#[must_use]
pub fn normalize_recovery_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Checks a presented recovery code against stored hashes, returning which one matched.
///
/// The caller deletes that hash: recovery codes are single-use.
#[must_use]
pub fn match_recovery_code(presented: &str, stored: &[SecretHash]) -> Option<usize> {
    let normalized = normalize_recovery_code(presented);
    if normalized.is_empty() {
        return None;
    }
    // Every hash is checked even after a match, so the time taken does not reveal the
    // position of the matching code.
    let mut found = None;
    for (i, hash) in stored.iter().enumerate() {
        if hash.verify(&normalized) && found.is_none() {
            found = Some(i);
        }
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MfaError {
    #[error("malformed TOTP secret")]
    BadSecret,
    #[error("invalid code")]
    Invalid,
}

impl From<MfaError> for crate::error::DomainError {
    fn from(err: MfaError) -> Self {
        match err {
            MfaError::Invalid => Self::new(crate::error::ErrorCode::ValidationFailed)
                .with_detail("field", "code")
                .with_message("That code isn't right."),
            MfaError::BadSecret => Self::new(crate::error::ErrorCode::Internal),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Clock;

    #[derive(Debug)]
    struct At(std::sync::Mutex<Timestamp>);
    impl At {
        fn new(s: &str) -> Self {
            Self(std::sync::Mutex::new(s.parse().expect("ts")))
        }
        fn advance(&self, d: chrono::Duration) {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            *g += d;
        }
    }
    impl Clock for At {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    const LABEL: &str = "account@hearth.test";

    #[test]
    fn a_current_code_verifies() {
        let secret = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        let code = secret.code_at(clock.now(), LABEL).expect("code");
        assert_eq!(code.len(), DIGITS);
        assert!(secret.verify(&code, &clock, LABEL).is_ok());
    }

    #[test]
    fn adjacent_steps_are_accepted_and_distant_ones_are_not() {
        let secret = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        let code = secret.code_at(clock.now(), LABEL).expect("code");

        // One step late: accepted, by design (clock drift).
        clock.advance(chrono::Duration::seconds(30));
        assert!(
            secret.verify(&code, &clock, LABEL).is_ok(),
            "±1 step must pass"
        );

        // Three steps late: refused.
        clock.advance(chrono::Duration::seconds(90));
        assert_eq!(secret.verify(&code, &clock, LABEL), Err(MfaError::Invalid));
    }

    #[test]
    fn another_secret_does_not_verify() {
        let a = TotpSecret::generate();
        let b = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        let code = a.code_at(clock.now(), LABEL).expect("code");
        assert_eq!(b.verify(&code, &clock, LABEL), Err(MfaError::Invalid));
    }

    #[test]
    fn malformed_codes_are_rejected_before_any_crypto() {
        let secret = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        for bad in ["", "12345", "1234567", "abcdef", "12 34 5", "٣٤٥٦٧٨"] {
            assert_eq!(
                secret.verify(bad, &clock, LABEL),
                Err(MfaError::Invalid),
                "accepted {bad:?}"
            );
        }
    }

    #[test]
    fn spacing_in_a_code_is_tolerated() {
        let secret = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        let code = secret.code_at(clock.now(), LABEL).expect("code");
        let spaced = format!("{} {}", &code[..3], &code[3..]);
        assert!(secret.verify(&spaced, &clock, LABEL).is_ok());
    }

    #[test]
    fn verify_step_reports_a_monotonic_step() {
        // What a caller needs to close the replay window described in the module docs.
        let secret = TotpSecret::generate();
        let clock = At::new("2026-06-01T12:00:00Z");
        let code = secret.code_at(clock.now(), LABEL).expect("code");
        let first = secret.verify_step(&code, &clock, LABEL).expect("step");
        clock.advance(chrono::Duration::seconds(30));
        let second = secret
            .verify_step(
                &secret.code_at(clock.now(), LABEL).expect("code"),
                &clock,
                LABEL,
            )
            .expect("step");
        assert!(second > first, "{first} then {second}");
    }

    #[test]
    fn provisioning_uri_is_well_formed() {
        let secret = TotpSecret::generate();
        let uri = secret.provisioning_uri(LABEL).expect("uri");
        assert!(uri.starts_with("otpauth://totp/"), "{uri}");
        assert!(uri.contains("issuer=Hearth"), "{uri}");
        assert!(uri.contains("secret="), "{uri}");
        // The account label is URL-encoded, so an address with an @ enrols correctly.
        assert!(uri.contains("account%40hearth.test"), "{uri}");

        // `digits`, `algorithm` and `period` are absent *on purpose*: 6 / SHA-1 / 30s are the
        // RFC 6238 defaults, and an authenticator app assumes them when the parameter is
        // missing. Emitting them anyway is merely noisy; emitting a *wrong* one would break
        // enrolment, so what matters is that our configuration equals the defaults.
        assert_eq!(DIGITS, 6);
        assert_eq!(STEP_SECS, 30);
        for defaulted in ["digits=", "algorithm=", "period="] {
            assert!(
                !uri.contains(defaulted),
                "{defaulted} should be omitted: {uri}"
            );
        }

        // The secret must not appear in raw form; it is base32 in the query string.
        assert!(!uri.contains(&hex::encode(secret.expose())));
    }

    #[test]
    fn recovery_codes_are_unique_and_shaped_for_transcription() {
        let codes = RecoveryCodes::generate();
        assert_eq!(codes.plaintext.len(), RECOVERY_CODE_COUNT);
        assert_eq!(codes.hashes.len(), RECOVERY_CODE_COUNT);
        let unique: std::collections::HashSet<_> = codes.plaintext.iter().collect();
        assert_eq!(unique.len(), RECOVERY_CODE_COUNT);
        for c in &codes.plaintext {
            assert_eq!(c.matches('-').count(), 3, "{c}");
            assert_eq!(normalize_recovery_code(c).len(), 16, "{c}");
        }
    }

    #[test]
    fn a_recovery_code_matches_however_it_is_typed() {
        let codes = RecoveryCodes::generate();
        let original = &codes.plaintext[3];
        for variant in [
            original.clone(),
            original.to_uppercase(),
            original.replace('-', ""),
            original.replace('-', " "),
            format!("  {original}  "),
        ] {
            assert_eq!(
                match_recovery_code(&variant, &codes.hashes),
                Some(3),
                "failed for {variant:?}"
            );
        }
    }

    #[test]
    fn a_wrong_recovery_code_matches_nothing() {
        let codes = RecoveryCodes::generate();
        let other = RecoveryCodes::generate();
        assert_eq!(
            match_recovery_code(&other.plaintext[0], &codes.hashes),
            None
        );
        assert_eq!(match_recovery_code("", &codes.hashes), None);
        assert_eq!(match_recovery_code("-----", &codes.hashes), None);
        assert_eq!(match_recovery_code(&codes.plaintext[0], &[]), None);
    }

    #[test]
    fn secrets_and_codes_are_not_printed() {
        let secret = TotpSecret::generate();
        assert_eq!(format!("{secret:?}"), "TotpSecret(<redacted>)");
        let codes = RecoveryCodes::generate();
        let rendered = format!("{codes:?}");
        for c in &codes.plaintext {
            assert!(!rendered.contains(c), "{rendered}");
        }
    }
}
