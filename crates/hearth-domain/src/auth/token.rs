//! Access tokens. RECON_SPEC.md §12.1.
//!
//! Ed25519-signed JWTs, 10-minute TTL, carrying `sub`, `sid`, `jti`, `iat`, `exp` and `cv`.
//! Not stored server-side.
//!
//! # Why asymmetric, when one service issues and validates them today
//!
//! Because that stops being true in Phase 3. The gateway (`hearth-gate`) validates tokens on
//! every connection; with a shared HMAC secret it would also be able to *mint* them, so a
//! compromise of the component with the largest attack surface — a long-lived socket server
//! — would be a compromise of the whole identity system. With Ed25519 the gateway holds only
//! a public key.
//!
//! # The revocation window, stated plainly
//!
//! A stateless 10-minute token cannot be revoked. §12.1 closes that over the gateway (live
//! connections are dropped on `session.revoked`) and at refresh time, but on REST the
//! residual exposure is bounded by the TTL and nothing else. That is a deliberate trade
//! against a database read on every request, and it is why the TTL is short.

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};

use crate::clock::{Clock, Timestamp};
use crate::ids::{AccountId, SessionId};

/// How long an access token is valid.
pub const ACCESS_TTL: chrono::Duration = chrono::Duration::minutes(10);

/// Tolerance for clock skew between the issuer and a validator.
///
/// Small on purpose: it widens the effective lifetime of a revoked token by exactly this
/// much, so it buys skew tolerance at a direct cost to the revocation window.
pub const LEEWAY: chrono::Duration = chrono::Duration::seconds(30);

/// The claim set.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccessClaims {
    /// Subject: the account.
    pub sub: AccountId,
    /// The session this token was issued against, so revoking a session invalidates it at
    /// the next refresh and on the gateway.
    pub sid: SessionId,
    /// Unique token id, for replay tracking if it is ever needed.
    pub jti: uuid::Uuid,
    /// Issued at, as a Unix timestamp.
    pub iat: i64,
    /// Expiry, as a Unix timestamp.
    pub exp: i64,
    /// Capability-semantics version (RECON_SPEC.md §10.3 `caps_version`), so a client whose
    /// cached capability meanings are stale can be handed a fresh snapshot.
    pub cv: u32,
    /// Token type discriminator. Always [`TYP_ACCESS`].
    ///
    /// Present so an MFA challenge can never be presented as an access token. The two claim
    /// sets already differ structurally (a challenge has no `sid`), but relying on a missing
    /// field to make deserialization fail is an accident waiting to be undone by someone
    /// adding a `#[serde(default)]`. An explicit, checked discriminator is the guarantee.
    #[serde(default = "typ_access")]
    pub typ: String,
}

/// `typ` value for an access token.
pub const TYP_ACCESS: &str = "access";
/// `typ` value for an MFA challenge.
pub const TYP_MFA_CHALLENGE: &str = "mfa";
/// `typ` value for a grant to upload bytes for one reserved asset.
pub const TYP_MEDIA_UPLOAD: &str = "media.upload";
/// `typ` value for a grant to fetch one asset's bytes.
pub const TYP_MEDIA_FETCH: &str = "media.fetch";

fn typ_access() -> String {
    TYP_ACCESS.to_owned()
}

/// How long an MFA challenge is good for.
///
/// Long enough to open an authenticator app and wait out a step boundary, short enough that
/// a captured challenge — which proves the password was already entered correctly — is not a
/// durable credential.
pub const CHALLENGE_TTL: chrono::Duration = chrono::Duration::minutes(5);

/// Issued after a correct password when MFA is enabled, and accepted only by the MFA
/// verification endpoint.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChallengeClaims {
    pub sub: AccountId,
    pub jti: uuid::Uuid,
    pub iat: i64,
    pub exp: i64,
    pub typ: String,
}

impl ChallengeClaims {
    #[must_use]
    pub fn new(sub: AccountId, now: Timestamp) -> Self {
        Self {
            sub,
            jti: uuid::Uuid::now_v7(),
            iat: now.timestamp(),
            exp: (now + CHALLENGE_TTL).timestamp(),
            typ: TYP_MFA_CHALLENGE.to_owned(),
        }
    }
}

impl AccessClaims {
    #[must_use]
    pub fn new(sub: AccountId, sid: SessionId, caps_version: u32, now: Timestamp) -> Self {
        Self {
            sub,
            sid,
            jti: uuid::Uuid::now_v7(),
            iat: now.timestamp(),
            exp: (now + ACCESS_TTL).timestamp(),
            cv: caps_version,
            typ: TYP_ACCESS.to_owned(),
        }
    }
}

/// A grant to do one thing to one asset, for a short time. RECON_SPEC.md §15 Phase 8.
///
/// This is how "presigned" is implemented. A presigned S3 URL is a signed statement that the
/// bearer may do one operation on one key until a deadline, and that is exactly what this is —
/// the signature is ours rather than the storage provider's, which is what lets a filesystem
/// backend offer the same shape as an object store.
///
/// It is a **separate token type** rather than a scope on an access token, for the reason
/// Phase 1 established: a media grant has no `sid`, so it cannot deserialize as access claims
/// and therefore cannot authorize an API request however it is presented. That property is
/// asserted in both directions in this module's tests.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MediaClaims {
    /// The account the grant was issued to. Carried so a leaked URL is attributable, and so a
    /// future revocation check has something to match on.
    pub sub: AccountId,
    /// The asset this grant is good for, and no other.
    pub aid: uuid::Uuid,
    pub exp: i64,
    pub iat: i64,
    pub typ: String,
}

/// Which operation a media grant authorizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaOp {
    /// Write the bytes of a reserved, still-empty asset.
    Upload,
    /// Read an asset's bytes.
    Fetch,
}

impl MediaOp {
    const fn typ(self) -> &'static str {
        match self {
            Self::Upload => TYP_MEDIA_UPLOAD,
            Self::Fetch => TYP_MEDIA_FETCH,
        }
    }
}

/// The signing half. Held only by whatever issues tokens.
pub struct SigningKey {
    encoding: EncodingKey,
    public_pem: String,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SigningKey(<redacted>)")
    }
}

impl SigningKey {
    /// Generates a fresh keypair.
    ///
    /// Used in tests, and in development when no key is configured — in which case tokens do
    /// not survive a restart, which the server logs loudly rather than hiding.
    pub fn generate() -> Result<Self, TokenError> {
        use ed25519_dalek::pkcs8::{EncodePrivateKey, EncodePublicKey};
        let signing = ed25519_dalek::SigningKey::generate(&mut rand::rngs::OsRng);
        let private_pem = signing
            .to_pkcs8_pem(pkcs8::LineEnding::LF)
            .map_err(|_| TokenError::KeyGeneration)?;
        let public_pem = signing
            .verifying_key()
            .to_public_key_pem(pkcs8::LineEnding::LF)
            .map_err(|_| TokenError::KeyGeneration)?;
        Self::from_pem(private_pem.as_bytes(), public_pem.as_bytes())
    }

    /// Loads a configured keypair from PKCS#8 and SPKI PEM.
    pub fn from_pem(private_pem: &[u8], public_pem: &[u8]) -> Result<Self, TokenError> {
        let encoding =
            EncodingKey::from_ed_pem(private_pem).map_err(|_| TokenError::MalformedKey)?;
        // Parsed eagerly so a bad public key fails at startup rather than on the first
        // request that tries to validate a token.
        let public = std::str::from_utf8(public_pem).map_err(|_| TokenError::MalformedKey)?;
        DecodingKey::from_ed_pem(public_pem).map_err(|_| TokenError::MalformedKey)?;
        Ok(Self {
            encoding,
            public_pem: public.to_owned(),
        })
    }

    /// The public half, to hand to a validator.
    pub fn verifying_key(&self) -> Result<VerifyingKey, TokenError> {
        VerifyingKey::from_pem(self.public_pem.as_bytes())
    }

    /// The public key in PEM, for configuring another service.
    #[must_use]
    pub fn public_pem(&self) -> &str {
        &self.public_pem
    }

    /// Signs a claim set.
    pub fn sign(&self, claims: &AccessClaims) -> Result<String, TokenError> {
        let header = Header::new(Algorithm::EdDSA);
        jsonwebtoken::encode(&header, claims, &self.encoding).map_err(|_| TokenError::SignFailed)
    }

    /// Issues an MFA challenge.
    pub fn issue_challenge<C: Clock>(
        &self,
        clock: &C,
        sub: AccountId,
    ) -> Result<String, TokenError> {
        let claims = ChallengeClaims::new(sub, clock.now());
        jsonwebtoken::encode(&Header::new(Algorithm::EdDSA), &claims, &self.encoding)
            .map_err(|_| TokenError::SignFailed)
    }

    /// Issues a token for a session.
    pub fn issue<C: Clock>(
        &self,
        clock: &C,
        sub: AccountId,
        sid: SessionId,
        caps_version: u32,
    ) -> Result<String, TokenError> {
        self.sign(&AccessClaims::new(sub, sid, caps_version, clock.now()))
    }

    /// Issues a short-lived grant over one asset.
    ///
    /// `ttl` is the caller's to choose because the two operations want different ones: an
    /// upload grant should outlive a slow connection on a large file, while a fetch grant
    /// ends up in an `<img src>` and in whatever caches sit in front of it.
    pub fn issue_media_grant<C: Clock>(
        &self,
        clock: &C,
        sub: AccountId,
        asset_id: uuid::Uuid,
        op: MediaOp,
        ttl: chrono::Duration,
    ) -> Result<String, TokenError> {
        let now = clock.now();
        let claims = MediaClaims {
            sub,
            aid: asset_id,
            iat: now.timestamp(),
            exp: (now + ttl).timestamp(),
            typ: op.typ().to_owned(),
        };
        jsonwebtoken::encode(&Header::new(Algorithm::EdDSA), &claims, &self.encoding)
            .map_err(|_| TokenError::SignFailed)
    }
}

/// The verifying half. Safe to distribute.
pub struct VerifyingKey {
    decoding: DecodingKey,
}

impl std::fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VerifyingKey")
    }
}

impl VerifyingKey {
    pub fn from_pem(public_pem: &[u8]) -> Result<Self, TokenError> {
        Ok(Self {
            decoding: DecodingKey::from_ed_pem(public_pem).map_err(|_| TokenError::MalformedKey)?,
        })
    }

    /// Validates a token and returns its claims.
    ///
    /// The algorithm is pinned to EdDSA. Accepting whatever the token's own header asks for
    /// is the classic JWT vulnerability — a token presenting `alg: none`, or an HMAC token
    /// verified against the public key as if it were a shared secret.
    pub fn verify<C: Clock>(&self, token: &str, clock: &C) -> Result<AccessClaims, TokenError> {
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.leeway = u64::try_from(LEEWAY.num_seconds()).unwrap_or(0);
        validation.required_spec_claims = ["exp", "sub"].into_iter().map(String::from).collect();
        // jsonwebtoken validates expiry against the system clock, which would make expiry
        // untestable with a fake clock and would mean this crate reads a clock it was not
        // given. Its check is disabled and applied below against the injected clock instead.
        validation.validate_exp = false;

        let data = jsonwebtoken::decode::<AccessClaims>(token, &self.decoding, &validation)
            .map_err(|_| TokenError::Invalid)?;

        let now = clock.now().timestamp();
        let leeway = LEEWAY.num_seconds();
        if data.claims.exp + leeway < now {
            return Err(TokenError::Expired);
        }
        if data.claims.iat - leeway > now {
            // Issued in the future: either serious skew or a forged claim set.
            return Err(TokenError::Invalid);
        }
        if data.claims.typ != TYP_ACCESS {
            return Err(TokenError::WrongType);
        }
        Ok(data.claims)
    }

    /// Validates an MFA challenge.
    ///
    /// A separate entry point, not a flag on [`Self::verify`]: the two tokens authorize
    /// entirely different things, and a boolean parameter is exactly the kind of argument a
    /// call site gets wrong.
    pub fn verify_challenge<C: Clock>(
        &self,
        token: &str,
        clock: &C,
    ) -> Result<ChallengeClaims, TokenError> {
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.leeway = u64::try_from(LEEWAY.num_seconds()).unwrap_or(0);
        validation.required_spec_claims = ["exp", "sub"].into_iter().map(String::from).collect();
        validation.validate_exp = false;

        let data = jsonwebtoken::decode::<ChallengeClaims>(token, &self.decoding, &validation)
            .map_err(|_| TokenError::Invalid)?;
        let now = clock.now().timestamp();
        let leeway = LEEWAY.num_seconds();
        if data.claims.exp + leeway < now {
            return Err(TokenError::Expired);
        }
        if data.claims.iat - leeway > now {
            return Err(TokenError::Invalid);
        }
        if data.claims.typ != TYP_MFA_CHALLENGE {
            return Err(TokenError::WrongType);
        }
        Ok(data.claims)
    }

    /// Verifies a media grant, and that it is for `op` and for `asset_id`.
    ///
    /// The asset id is checked **here** rather than by the caller comparing fields afterwards.
    /// A signed grant for asset A presented on a request for asset B is the whole attack, and
    /// leaving that comparison to each call site means every new endpoint is a chance to omit
    /// it.
    pub fn verify_media_grant<C: Clock>(
        &self,
        token: &str,
        clock: &C,
        op: MediaOp,
        asset_id: uuid::Uuid,
    ) -> Result<MediaClaims, TokenError> {
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.leeway = u64::try_from(LEEWAY.num_seconds()).unwrap_or(0);
        validation.required_spec_claims = ["exp", "sub"].into_iter().map(String::from).collect();
        validation.validate_exp = false;

        let data = jsonwebtoken::decode::<MediaClaims>(token, &self.decoding, &validation)
            .map_err(|_| TokenError::Invalid)?;
        let now = clock.now().timestamp();
        let leeway = LEEWAY.num_seconds();
        if data.claims.exp + leeway < now {
            return Err(TokenError::Expired);
        }
        if data.claims.iat - leeway > now {
            return Err(TokenError::Invalid);
        }
        if data.claims.typ != op.typ() {
            return Err(TokenError::WrongType);
        }
        if data.claims.aid != asset_id {
            return Err(TokenError::WrongType);
        }
        Ok(data.claims)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("could not generate a key")]
    KeyGeneration,
    #[error("malformed key")]
    MalformedKey,
    #[error("could not sign")]
    SignFailed,
    #[error("token is invalid")]
    Invalid,
    #[error("token has expired")]
    Expired,
    #[error("token is of the wrong type")]
    WrongType,
}

impl From<TokenError> for crate::error::DomainError {
    fn from(err: TokenError) -> Self {
        match err {
            TokenError::Expired => Self::new(crate::error::ErrorCode::TokenExpired),
            TokenError::Invalid | TokenError::WrongType => {
                Self::new(crate::error::ErrorCode::Unauthenticated)
            }
            // A key or signing failure is our bug, not the caller's.
            _ => Self::new(crate::error::ErrorCode::Internal),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;

    fn fixture() -> (SigningKey, AccountId, SessionId) {
        (
            SigningKey::generate().expect("keygen"),
            AccountId::new(),
            SessionId::new(),
        )
    }

    #[test]
    fn signs_and_verifies_a_round_trip() {
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let token = key.issue(&clock, sub, sid, 1).expect("issue");
        let claims = key
            .verifying_key()
            .expect("pub")
            .verify(&token, &clock)
            .expect("verify");
        assert_eq!(claims.sub, sub);
        assert_eq!(claims.sid, sid);
        assert_eq!(claims.cv, 1);
        assert_eq!(claims.exp - claims.iat, ACCESS_TTL.num_seconds());
    }

    #[test]
    fn a_token_from_another_key_is_rejected() {
        // The property that makes an asymmetric scheme worth the trouble.
        let (key_a, sub, sid) = fixture();
        let key_b = SigningKey::generate().expect("keygen");
        let clock = SystemClock;
        let token = key_a.issue(&clock, sub, sid, 0).expect("issue");
        assert_eq!(
            key_b.verifying_key().expect("pub").verify(&token, &clock),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn a_tampered_payload_is_rejected() {
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let token = key.issue(&clock, sub, sid, 0).expect("issue");
        let mut parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        // Swap the payload for one claiming a different subject.
        let forged = AccessClaims::new(AccountId::new(), sid, 0, clock.now());
        let payload = serde_json::to_vec(&forged).expect("json");
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload);
        parts[1] = &encoded;
        let tampered = parts.join(".");
        assert!(key
            .verifying_key()
            .expect("pub")
            .verify(&tampered, &clock)
            .is_err());
    }

    #[test]
    fn the_none_algorithm_is_rejected() {
        // The classic JWT attack: an unsigned token whose header asks for no verification.
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let claims = AccessClaims::new(sub, sid, 0, clock.now());
        use base64::Engine as _;
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header = enc.encode(br#"{"alg":"none","typ":"JWT"}"#);
        let payload = enc.encode(serde_json::to_vec(&claims).expect("json"));
        let unsigned = format!("{header}.{payload}.");
        assert_eq!(
            key.verifying_key().expect("pub").verify(&unsigned, &clock),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn an_hmac_token_signed_with_the_public_key_is_rejected() {
        // The algorithm-confusion attack: treat the published public key as an HMAC secret.
        // Pinning the algorithm to EdDSA is what defeats it.
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let claims = AccessClaims::new(sub, sid, 0, clock.now());
        let hmac = jsonwebtoken::encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(key.public_pem().as_bytes()),
        )
        .expect("hmac sign");
        assert_eq!(
            key.verifying_key().expect("pub").verify(&hmac, &clock),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn expiry_is_enforced_against_the_injected_clock() {
        let (key, sub, sid) = fixture();
        let clock = hearth_testkit_clock();
        let token = key.issue(&clock, sub, sid, 0).expect("issue");
        let public = key.verifying_key().expect("pub");
        assert!(public.verify(&token, &clock).is_ok());

        // Just inside the TTL plus leeway.
        clock.advance(ACCESS_TTL);
        assert!(
            public.verify(&token, &clock).is_ok(),
            "still valid within leeway"
        );

        // Well past it.
        clock.advance(LEEWAY + chrono::Duration::seconds(5));
        assert_eq!(public.verify(&token, &clock), Err(TokenError::Expired));
    }

    #[test]
    fn a_token_issued_in_the_future_is_rejected() {
        let (key, sub, sid) = fixture();
        let clock = hearth_testkit_clock();
        let token = key.issue(&clock, sub, sid, 0).expect("issue");
        // Rewind well past the leeway: the token now claims to have been issued later than
        // "now", which is either serious skew or a forgery.
        clock.set(clock.now() - chrono::Duration::hours(1));
        assert_eq!(
            key.verifying_key().expect("pub").verify(&token, &clock),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn each_token_has_a_distinct_id() {
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            let token = key.issue(&clock, sub, sid, 0).expect("issue");
            let claims = key
                .verifying_key()
                .expect("pub")
                .verify(&token, &clock)
                .expect("verify");
            assert!(seen.insert(claims.jti), "duplicate jti");
        }
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        let (key, _, _) = fixture();
        let public = key.verifying_key().expect("pub");
        let clock = SystemClock;
        for bad in ["", ".", "..", "a.b.c", "not a token", "Bearer x"] {
            assert!(public.verify(bad, &clock).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn keys_round_trip_through_pem() {
        let key = SigningKey::generate().expect("keygen");
        assert!(key.public_pem().starts_with("-----BEGIN PUBLIC KEY-----"));
        let reloaded = VerifyingKey::from_pem(key.public_pem().as_bytes()).expect("reload");
        let clock = SystemClock;
        let token = key
            .issue(&clock, AccountId::new(), SessionId::new(), 0)
            .expect("issue");
        assert!(reloaded.verify(&token, &clock).is_ok());
    }

    #[test]
    fn malformed_pem_is_rejected() {
        assert_eq!(
            VerifyingKey::from_pem(b"not pem").unwrap_err(),
            TokenError::MalformedKey
        );
        assert_eq!(
            SigningKey::from_pem(b"nope", b"nope").unwrap_err(),
            TokenError::MalformedKey
        );
    }

    #[test]
    fn a_challenge_cannot_be_used_as_an_access_token() {
        // The property the `typ` claim exists for. A challenge proves only that a password
        // was correct; accepting one as an access token would make MFA decorative.
        let (key, sub, _) = fixture();
        let clock = SystemClock;
        let challenge = key.issue_challenge(&clock, sub).expect("challenge");
        let public = key.verifying_key().expect("pub");
        assert_eq!(public.verify(&challenge, &clock), Err(TokenError::Invalid));
        // Invalid, not WrongType: a challenge has no `sid`, so it fails to deserialize as an
        // access claim set before the discriminator is even reached. Both doors are shut.
        assert!(public.verify_challenge(&challenge, &clock).is_ok());
    }

    #[test]
    fn an_access_token_is_not_accepted_as_a_challenge() {
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let access = key.issue(&clock, sub, sid, 0).expect("issue");
        assert_eq!(
            key.verifying_key()
                .expect("pub")
                .verify_challenge(&access, &clock),
            Err(TokenError::WrongType)
        );
    }

    #[test]
    fn a_forged_typ_claim_is_rejected() {
        // Directly exercises the discriminator: a well-formed, correctly-signed access token
        // whose `typ` says something else must not pass.
        let (key, sub, sid) = fixture();
        let clock = SystemClock;
        let mut claims = AccessClaims::new(sub, sid, 0, clock.now());
        claims.typ = TYP_MFA_CHALLENGE.to_owned();
        let token = key.sign(&claims).expect("sign");
        assert_eq!(
            key.verifying_key().expect("pub").verify(&token, &clock),
            Err(TokenError::WrongType)
        );
    }

    #[test]
    fn a_challenge_is_usable_but_short_lived() {
        // The bound that matters is against the TOTP step, not against ACCESS_TTL: the
        // challenge must survive long enough for someone to open an authenticator app and
        // wait out a step boundary, and no longer than necessary, because it is a bearer
        // credential proving the password was already entered correctly.
        let step =
            chrono::Duration::seconds(i64::try_from(crate::auth::mfa::STEP_SECS).unwrap_or(30));
        assert!(
            CHALLENGE_TTL >= step * 2,
            "too short to span a step boundary"
        );
        assert!(
            CHALLENGE_TTL <= chrono::Duration::minutes(15),
            "too long for a bearer proof"
        );
        let (key, sub, _) = fixture();
        let clock = hearth_testkit_clock();
        let challenge = key.issue_challenge(&clock, sub).expect("challenge");
        let public = key.verifying_key().expect("pub");
        assert!(public.verify_challenge(&challenge, &clock).is_ok());
        clock.advance(CHALLENGE_TTL + LEEWAY + chrono::Duration::seconds(5));
        assert_eq!(
            public.verify_challenge(&challenge, &clock),
            Err(TokenError::Expired)
        );
    }

    #[test]
    fn secrets_are_not_printed() {
        let key = SigningKey::generate().expect("keygen");
        assert_eq!(format!("{key:?}"), "SigningKey(<redacted>)");
    }

    /// A local fake clock, so this module does not depend on `hearth-testkit` (which depends
    /// on this crate).
    fn hearth_testkit_clock() -> LocalFakeClock {
        LocalFakeClock(std::sync::Mutex::new(
            "2026-01-01T00:00:00Z".parse().expect("fixture timestamp"),
        ))
    }

    #[derive(Debug)]
    struct LocalFakeClock(std::sync::Mutex<Timestamp>);

    impl LocalFakeClock {
        fn advance(&self, by: chrono::Duration) {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            *g += by;
        }
        fn set(&self, to: Timestamp) {
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = to;
        }
    }

    impl Clock for LocalFakeClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    #[test]
    fn a_media_grant_is_good_for_one_asset_and_one_operation() {
        let (sk, sub, _) = fixture();
        let vk = sk.verifying_key().expect("pub");
        let clock = hearth_testkit_clock();
        let asset = uuid::Uuid::now_v7();
        let other = uuid::Uuid::now_v7();
        let token = sk
            .issue_media_grant(
                &clock,
                sub,
                asset,
                MediaOp::Fetch,
                chrono::Duration::minutes(5),
            )
            .expect("issue");

        assert_eq!(
            vk.verify_media_grant(&token, &clock, MediaOp::Fetch, asset)
                .expect("verify")
                .aid,
            asset
        );
        // A different asset: the id is checked inside verify, so no call site can omit it.
        assert_eq!(
            vk.verify_media_grant(&token, &clock, MediaOp::Fetch, other)
                .expect_err("other asset"),
            TokenError::WrongType
        );
        // A fetch grant does not authorize an upload.
        assert_eq!(
            vk.verify_media_grant(&token, &clock, MediaOp::Upload, asset)
                .expect_err("wrong op"),
            TokenError::WrongType
        );
    }

    #[test]
    fn a_media_grant_cannot_authorize_an_api_request() {
        // The property the separate token type exists for. A media grant carries no `sid`, so
        // it cannot even deserialize as access claims, let alone pass as one.
        let (sk, sub, _) = fixture();
        let vk = sk.verifying_key().expect("pub");
        let clock = hearth_testkit_clock();
        let token = sk
            .issue_media_grant(
                &clock,
                sub,
                uuid::Uuid::now_v7(),
                MediaOp::Fetch,
                chrono::Duration::minutes(5),
            )
            .expect("issue");
        assert!(vk.verify(&token, &clock).is_err());
        assert!(vk.verify_challenge(&token, &clock).is_err());
    }

    #[test]
    fn an_access_token_is_not_a_media_grant() {
        // And the other direction: a real session token presented as a delivery signature.
        let (sk, sub, sid) = fixture();
        let vk = sk.verifying_key().expect("pub");
        let clock = hearth_testkit_clock();
        let asset = uuid::Uuid::now_v7();
        let access = sk.issue(&clock, sub, sid, 1).expect("issue");
        assert!(vk
            .verify_media_grant(&access, &clock, MediaOp::Fetch, asset)
            .is_err());
    }

    #[test]
    fn a_media_grant_expires() {
        let (sk, sub, _) = fixture();
        let vk = sk.verifying_key().expect("pub");
        let clock = hearth_testkit_clock();
        let asset = uuid::Uuid::now_v7();
        let token = sk
            .issue_media_grant(
                &clock,
                sub,
                asset,
                MediaOp::Upload,
                chrono::Duration::minutes(5),
            )
            .expect("issue");
        clock.advance(chrono::Duration::minutes(10));
        assert_eq!(
            vk.verify_media_grant(&token, &clock, MediaOp::Upload, asset)
                .expect_err("expired"),
            TokenError::Expired
        );
    }
}
