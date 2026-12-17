//! Password hashing. RECON_SPEC.md §12.1.
//!
//! Argon2id, with the parameters recorded inside the stored hash string so they can be
//! raised later without invalidating anyone's password: a login re-hashes transparently when
//! the stored parameters are weaker than current policy.
//!
//! # The anti-enumeration property
//!
//! §1.1 observed that a mature product returns the same message whether the identifier is
//! unknown or the password is wrong, and flagged it as worth confirming. We do it regardless,
//! and the subtle half is **timing**: returning early for an unknown identifier makes the
//! response measurably faster than one that performed a real hash verification, which leaks
//! exactly what the identical message was hiding. [`verify_or_dummy`] exists so the unknown
//! branch does the same work as the known branch.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;

/// Tuning parameters.
///
/// RECON_SPEC.md §12.1 targets roughly 250 ms on production hardware. These are a starting
/// point to be benchmarked on the real deployment, not a final answer — [`Policy::benchmark`]
/// is how that measurement gets made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Memory cost, in KiB.
    pub memory_kib: u32,
    /// Time cost, in passes.
    pub iterations: u32,
    /// Degree of parallelism.
    pub lanes: u32,
}

impl Policy {
    /// Current policy.
    ///
    /// 19 MiB / 2 passes / 1 lane is the OWASP-documented Argon2id baseline. Memory is the
    /// parameter that actually resists GPU attack, so it is raised before iterations.
    pub const CURRENT: Self = Self {
        memory_kib: 19 * 1024,
        iterations: 2,
        lanes: 1,
    };

    /// Deliberately weak, for tests only.
    ///
    /// Without this a test suite that creates accounts spends its entire runtime hashing.
    /// It is a separate named constant rather than a conditional inside [`Self::CURRENT`] so
    /// it can never be selected by accident in a production build.
    pub const INSECURE_FOR_TESTS: Self = Self {
        memory_kib: 8,
        iterations: 1,
        lanes: 1,
    };

    fn argon2(self) -> Result<Argon2<'static>, PasswordError> {
        let params = Params::new(self.memory_kib, self.iterations, self.lanes, None)
            .map_err(|_| PasswordError::BadPolicy)?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
    }

    /// Measures one hash, so the deployment's parameters can be chosen from evidence.
    ///
    /// Takes a clock rather than reading one, keeping this crate free of ambient time.
    pub fn benchmark<C: crate::clock::Clock>(
        self,
        clock: &C,
    ) -> Result<chrono::Duration, PasswordError> {
        let start = clock.now();
        let _ = hash_with("benchmark-password", self)?;
        Ok(clock.now() - start)
    }
}

/// A stored password hash: the PHC string, including algorithm, parameters and salt.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHashString(String);

impl PasswordHashString {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reads a hash back from storage, rejecting anything unparseable.
    pub fn parse(stored: &str) -> Result<Self, PasswordError> {
        PasswordHash::new(stored).map_err(|_| PasswordError::MalformedHash)?;
        Ok(Self(stored.to_owned()))
    }

    /// Whether this hash was produced with weaker parameters than `policy`.
    ///
    /// Drives transparent re-hashing on login. Returns `false` when the parameters cannot be
    /// read: an unparseable hash is handled as a verification failure elsewhere, and
    /// reporting it as "needs rehash" here would invite a rehash of something that never
    /// verified.
    #[must_use]
    pub fn needs_rehash(&self, policy: Policy) -> bool {
        let Ok(parsed) = PasswordHash::new(&self.0) else {
            return false;
        };
        let Ok(params) = Params::try_from(&parsed) else {
            return false;
        };
        params.m_cost() < policy.memory_kib
            || params.t_cost() < policy.iterations
            || params.p_cost() < policy.lanes
    }
}

impl std::fmt::Debug for PasswordHashString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A hash is not a password, but it is offline-attackable; keep it out of logs.
        f.write_str("PasswordHashString(<redacted>)")
    }
}

/// Hashes a password under current policy.
pub fn hash(password: &str) -> Result<PasswordHashString, PasswordError> {
    hash_with(password, Policy::CURRENT)
}

/// Hashes under an explicit policy.
pub fn hash_with(password: &str, policy: Policy) -> Result<PasswordHashString, PasswordError> {
    let salt = SaltString::generate(&mut OsRng);
    let hashed = policy
        .argon2()?
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| PasswordError::HashFailed)?;
    Ok(PasswordHashString(hashed.to_string()))
}

/// Verifies a password against a stored hash.
///
/// Note that verification reads its parameters from the stored string, not from policy, so a
/// hash made under older parameters still verifies.
#[must_use]
pub fn verify(password: &str, stored: &PasswordHashString) -> bool {
    let Ok(parsed) = PasswordHash::new(&stored.0) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// A hash of a fixed dummy password, used when no account matched.
///
/// Computed once per process. Generating it lazily and reusing it is safe: it protects
/// nothing, and its only job is to make the unknown-identifier branch perform the same
/// Argon2 work as the known branch.
fn dummy_hash(policy: Policy) -> &'static PasswordHashString {
    use std::sync::OnceLock;
    static CELL: OnceLock<PasswordHashString> = OnceLock::new();
    static TEST_CELL: OnceLock<PasswordHashString> = OnceLock::new();
    let cell = if policy == Policy::INSECURE_FOR_TESTS {
        &TEST_CELL
    } else {
        &CELL
    };
    cell.get_or_init(|| {
        hash_with("hearth-dummy-password-not-a-credential", policy)
            .unwrap_or_else(|_| PasswordHashString(String::new()))
    })
}

/// Verifies against a stored hash, or burns equivalent time when there is none.
///
/// Call this on **every** sign-in attempt, passing `None` when the identifier matched no
/// account. The return value is the only thing that differs between the two branches; the
/// work done, and so the time taken, does not.
///
/// This is the function that makes §12.1's "uniform sign-in responses" true in practice
/// rather than only in the message text.
#[must_use]
pub fn verify_or_dummy(
    password: &str,
    stored: Option<&PasswordHashString>,
    policy: Policy,
) -> bool {
    match stored {
        Some(hash) => verify(password, hash),
        None => {
            // Compute and discard. The `black_box` keeps an optimiser from noticing the
            // result is unused and eliding the work that is the entire point.
            let outcome = verify(password, dummy_hash(policy));
            std::hint::black_box(outcome);
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PasswordError {
    #[error("invalid argon2 parameters")]
    BadPolicy,
    #[error("hashing failed")]
    HashFailed,
    #[error("stored password hash is malformed")]
    MalformedHash,
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST: Policy = Policy::INSECURE_FOR_TESTS;

    #[test]
    fn verifies_the_right_password_only() {
        let stored = hash_with("correct horse battery staple", TEST).expect("hash");
        assert!(verify("correct horse battery staple", &stored));
        assert!(!verify("Correct horse battery staple", &stored));
        assert!(!verify("", &stored));
        assert!(!verify("correct horse battery stapl", &stored));
    }

    #[test]
    fn identical_passwords_hash_differently() {
        // Per-hash salt. Without it, equal passwords would be visibly equal in the database,
        // which turns one leak into a list of accounts sharing a password.
        let a = hash_with("same", TEST).expect("a");
        let b = hash_with("same", TEST).expect("b");
        assert_ne!(a.as_str(), b.as_str());
        assert!(verify("same", &a) && verify("same", &b));
    }

    #[test]
    fn stored_hash_records_argon2id() {
        let stored = hash_with("x", TEST).expect("hash");
        assert!(
            stored.as_str().starts_with("$argon2id$"),
            "{}",
            stored.as_str()
        );
    }

    #[test]
    fn unknown_account_costs_the_same() {
        // The anti-enumeration property. Not a timing assertion — those are flaky under a
        // loaded CI runner — but a proof that the unknown branch performs a real
        // verification rather than returning early.
        //
        // Measured as a ratio against a known-account miss, with a generous bound: the point
        // is to catch "returns in nanoseconds because it skipped the hash", not to police
        // scheduler noise.
        let stored = hash_with("password", TEST).expect("hash");

        let t0 = std::time::Instant::now();
        for _ in 0..20 {
            assert!(!verify_or_dummy("wrong", Some(&stored), TEST));
        }
        let known = t0.elapsed();

        let t1 = std::time::Instant::now();
        for _ in 0..20 {
            assert!(!verify_or_dummy("wrong", None, TEST));
        }
        let unknown = t1.elapsed();

        let ratio = unknown.as_secs_f64() / known.as_secs_f64().max(f64::MIN_POSITIVE);
        assert!(
            (0.2..=5.0).contains(&ratio),
            "unknown-identifier branch took {unknown:?} vs {known:?} for a known one \
             (ratio {ratio:.3}); it is probably returning early instead of hashing"
        );
    }

    #[test]
    fn verify_or_dummy_still_accepts_a_correct_password() {
        let stored = hash_with("right", TEST).expect("hash");
        assert!(verify_or_dummy("right", Some(&stored), TEST));
        assert!(!verify_or_dummy("right", None, TEST));
    }

    #[test]
    fn rehash_is_requested_only_when_parameters_weakened() {
        let weak = hash_with("x", TEST).expect("weak");
        assert!(
            weak.needs_rehash(Policy::CURRENT),
            "a test-strength hash must be flagged against current policy"
        );
        let current = hash_with("x", Policy::CURRENT).expect("current");
        assert!(!current.needs_rehash(Policy::CURRENT));
        // Raising policy later must flag existing hashes.
        let raised = Policy {
            memory_kib: Policy::CURRENT.memory_kib * 2,
            ..Policy::CURRENT
        };
        assert!(current.needs_rehash(raised));
    }

    #[test]
    fn old_parameters_still_verify() {
        // The reason parameters live in the stored string: raising policy must not lock
        // anyone out of their account.
        let old = hash_with("legacy", TEST).expect("hash");
        assert!(verify("legacy", &old));
        assert!(old.needs_rehash(Policy::CURRENT));
    }

    #[test]
    fn malformed_stored_hash_fails_closed() {
        assert_eq!(
            PasswordHashString::parse("not-a-hash"),
            Err(PasswordError::MalformedHash)
        );
        // A hash that cannot be parsed must never verify, and must not be reported as
        // merely needing a rehash.
        let broken = PasswordHashString("$argon2id$garbage".to_owned());
        assert!(!verify("anything", &broken));
        assert!(!broken.needs_rehash(Policy::CURRENT));
    }

    #[test]
    fn stored_hash_round_trips() {
        let stored = hash_with("x", TEST).expect("hash");
        let reparsed = PasswordHashString::parse(stored.as_str()).expect("parse");
        assert_eq!(stored, reparsed);
        assert!(verify("x", &reparsed));
    }

    #[test]
    fn hash_is_not_printed() {
        let stored = hash_with("x", TEST).expect("hash");
        let rendered = format!("{stored:?}");
        assert!(!rendered.contains("argon2"), "{rendered}");
    }

    #[test]
    fn unicode_and_long_passwords_work() {
        for pw in ["日本語のパスワード", "🜚🜛🜜", &"a".repeat(1024)] {
            let stored = hash_with(pw, TEST).expect("hash");
            assert!(
                verify(pw, &stored),
                "failed for {} chars",
                pw.chars().count()
            );
        }
    }
}
