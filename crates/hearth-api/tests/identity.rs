//! Phase 1 integration tests. RECON_SPEC.md §15 Phase 1 done-criteria.
//!
//! Runs the real router against a real PostgreSQL, so these exercise handlers, repositories
//! and schema constraints together. Skipped unless `HEARTH_TEST_DATABASE_URL` is set.
//!
//! **The named database is wiped per run.** Point it at a throwaway.
//!
//! Each test gets its own schema-reset-free isolation by using unique handles, so they can
//! run concurrently without a mutex.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use hearth_domain::clock::Clock as _;
use http_body_util::BodyExt;
use tower::ServiceExt;

// ---------------------------------------------------------------- harness

struct Harness {
    app: axum::Router,
    pool: hearth_store::PgPool,
    clock: Arc<hearth_testkit::FakeClock>,
    vault: Arc<hearth_domain::auth::vault::VaultKey>,
}

async fn harness() -> Option<Harness> {
    let url = std::env::var("HEARTH_TEST_DATABASE_URL").ok()?;
    let pool = hearth_store::connect(&hearth_store::PoolConfig::new(&url))
        .await
        .expect("connect");
    hearth_store::migrate(&pool).await.expect("migrate");

    let clock = Arc::new(hearth_testkit::FakeClock::new());
    let keys = Arc::new(hearth_domain::auth::token::SigningKey::generate().expect("keygen"));
    let vault = Arc::new(hearth_domain::auth::vault::VaultKey::generate());
    let cfg = hearth_api::Config {
        bind: ([127, 0, 0, 1], 0).into(),
        database_url: url,
        database_max_connections: 5,
        migrate_on_start: false,
        request_timeout_ms: 30_000,
        max_concurrency: 64,
        log_filter: "off".to_owned(),
        log_json: false,
        jwt_private_key_pem: None,
        jwt_public_key_pem: None,
        vault_key_base64: None,
        gate_url: None,
        // Real Argon2 parameters would make this suite take minutes.
        insecure_fast_hashing: true,
        media_root: "/nonexistent-media-root".to_owned(),
        worker_in_process: false,
    };
    let state = hearth_api::AppState::new(
        pool.clone(),
        Arc::new(hearth_bus::MemoryBus::new()),
        clock.clone(),
        keys,
        vault.clone(),
        cfg.password_policy(),
        Arc::new(hearth_media::blob::MemoryBlobStore::new()),
    );
    Some(Harness {
        app: hearth_api::router::build(state, &cfg, None),
        pool,
        clock,
        vault,
    })
}

/// Skips the test body when no database is configured.
macro_rules! harness_or_skip {
    () => {
        match harness().await {
            Some(h) => h,
            None => {
                eprintln!("skipped: HEARTH_TEST_DATABASE_URL not set");
                return;
            }
        }
    };
}

impl Harness {
    async fn send(&self, req: Request<Body>) -> (StatusCode, serde_json::Value) {
        let res = self.app.clone().oneshot(req).await.expect("response");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, json)
    }

    async fn post(&self, path: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        self.send(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("req"),
        )
        .await
    }

    async fn post_auth(
        &self,
        path: &str,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        self.send(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .expect("req"),
        )
        .await
    }

    async fn get_auth(&self, path: &str, token: &str) -> (StatusCode, serde_json::Value) {
        self.send(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
    }

    async fn delete_auth(&self, path: &str, token: &str) -> (StatusCode, serde_json::Value) {
        self.send(
            Request::builder()
                .method("DELETE")
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
    }

    /// Registers a fresh account with a unique handle.
    async fn register(&self, tag: &str) -> (serde_json::Value, String) {
        let handle = unique_handle(tag);
        let (status, body) = self
            .post(
                "/v1/auth/register",
                serde_json::json!({
                    "handle": handle,
                    "email": format!("{handle}@hearth.test"),
                    "password": "correct-horse-battery-staple",
                    "display_name": "Test Account",
                }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "register failed: {body}");
        (body, handle)
    }
}

/// Signs in with the password alone and returns the MFA challenge it yields.
async fn challenge_for(h: &Harness, handle: &str) -> String {
    let (_, body) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle, "password": "correct-horse-battery-staple" }),
        )
        .await;
    body["challenge"]
        .as_str()
        .unwrap_or_else(|| panic!("expected an MFA challenge, got {body}"))
        .to_owned()
}

/// Unique per call, so tests share one database without colliding or needing a mutex.
///
/// v4, not v7: a v7 UUID's leading 48 bits are a millisecond timestamp, so its first hex
/// characters are identical for everything created in the same millisecond.
fn unique_handle(tag: &str) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{tag}{}", &id[..16])
}

// ---------------------------------------------------------------- registration & sign-in

#[tokio::test]
async fn two_accounts_can_register_and_sign_in() {
    // RECON_SPEC.md §15 Phase 1: "two accounts exist, each can sign in".
    let h = harness_or_skip!();
    let (a, handle_a) = h.register("alpha").await;
    let (b, handle_b) = h.register("beta").await;
    assert_ne!(a["account_id"], b["account_id"]);
    assert!(a["access_token"].as_str().expect("token").contains('.'));

    for handle in [&handle_a, &handle_b] {
        let (status, body) = h
            .post(
                "/v1/auth/login",
                serde_json::json!({ "identifier": handle, "password": "correct-horse-battery-staple" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["refresh_token"].is_string(), "{body}");
    }
}

#[tokio::test]
async fn login_works_by_handle_or_email() {
    let h = harness_or_skip!();
    let (_, handle) = h.register("ident").await;
    for identifier in [handle.clone(), format!("{handle}@hearth.test")] {
        let (status, _) = h
            .post(
                "/v1/auth/login",
                serde_json::json!({ "identifier": identifier, "password": "correct-horse-battery-staple" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "failed for {identifier}");
    }
    // Handle lookup is case-insensitive (CITEXT), because users do not remember case.
    let (status, _) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle.to_uppercase(), "password": "correct-horse-battery-staple" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_identifier_and_wrong_password_are_indistinguishable() {
    // RECON_SPEC.md §12.1 and §1.1: the anti-enumeration property, asserted on the actual
    // HTTP response rather than only on the helper that implements it.
    let h = harness_or_skip!();
    let (_, handle) = h.register("uniform").await;

    let (s1, b1) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle, "password": "wrong-password-entirely" }),
        )
        .await;
    let (s2, b2) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": unique_handle("ghost"), "password": "wrong-password-entirely" }),
        )
        .await;

    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    // Byte-identical bodies, not merely the same code: a differing message or detail would
    // leak just as effectively as a differing status.
    assert_eq!(b1["error"]["code"], b2["error"]["code"]);
    assert_eq!(b1["error"]["message"], b2["error"]["message"]);
    assert_eq!(b1["error"].get("detail"), b2["error"].get("detail"));
}

#[tokio::test]
async fn login_timing_does_not_disclose_account_existence() {
    // The timing half of the same property. Bounds are deliberately loose — this must catch
    // "returns instantly because it never hashed", not police scheduler noise on CI.
    let h = harness_or_skip!();
    let (_, handle) = h.register("timing").await;

    let mut known = std::time::Duration::ZERO;
    let mut unknown = std::time::Duration::ZERO;
    for _ in 0..10 {
        let t = std::time::Instant::now();
        let _ = h
            .post(
                "/v1/auth/login",
                serde_json::json!({ "identifier": handle, "password": "wrong" }),
            )
            .await;
        known += t.elapsed();

        let t = std::time::Instant::now();
        let _ = h
            .post(
                "/v1/auth/login",
                serde_json::json!({ "identifier": unique_handle("ghost"), "password": "wrong" }),
            )
            .await;
        unknown += t.elapsed();
    }
    let ratio = unknown.as_secs_f64() / known.as_secs_f64().max(f64::MIN_POSITIVE);
    assert!(
        (0.1..=10.0).contains(&ratio),
        "unknown-identifier logins took {unknown:?} vs {known:?} for known ones (ratio \
         {ratio:.3}); the unknown branch is probably skipping the password hash"
    );
}

#[tokio::test]
async fn duplicate_handle_is_refused() {
    let h = harness_or_skip!();
    let (_, handle) = h.register("dupe").await;
    let (status, body) = h
        .post(
            "/v1/auth/register",
            serde_json::json!({ "handle": handle, "password": "correct-horse-battery-staple" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "handle");
}

#[tokio::test]
async fn registration_validates_its_input() {
    let h = harness_or_skip!();
    for (field, body) in [
        (
            "handle",
            serde_json::json!({ "handle": "_bad", "password": "correct-horse-battery" }),
        ),
        (
            "password",
            serde_json::json!({ "handle": unique_handle("v"), "password": "short" }),
        ),
        (
            "email",
            serde_json::json!({ "handle": unique_handle("v"), "password": "correct-horse-battery", "email": "no-at-sign" }),
        ),
    ] {
        let (status, res) = h.post("/v1/auth/register", body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{res}");
        assert_eq!(res["error"]["detail"]["field"], field, "{res}");
    }
}

// ---------------------------------------------------------------- refresh rotation

#[tokio::test]
async fn refresh_rotates_and_the_old_token_stops_working() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("rotate").await;
    let first = reg["refresh_token"].as_str().expect("token").to_owned();

    let (status, body) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": first }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = body["refresh_token"].as_str().expect("token").to_owned();
    assert_ne!(first, second, "refresh must rotate the token");

    // The new one works.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": second }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_replayed_refresh_token_kills_its_whole_family() {
    // RECON_SPEC.md §15 Phase 1: "a replayed refresh token provably kills its family".
    let h = harness_or_skip!();
    let (reg, handle) = h.register("reuse").await;
    let stolen = reg["refresh_token"].as_str().expect("token").to_owned();

    // Legitimate rotation: `stolen` is now spent.
    let (status, body) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": stolen }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let live = body["refresh_token"].as_str().expect("token").to_owned();

    // The thief replays the spent token.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": stolen }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The victim's *current* token is now dead too: that is what makes theft detectable
    // rather than a silent, renewable session.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": live }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "reuse must revoke the entire family, not just the replayed token"
    );

    // And it is recorded.
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind::text FROM security_event e JOIN account a ON a.id = e.account_id \
         WHERE a.handle = $1::citext ORDER BY e.created_at",
    )
    .bind(&handle)
    .fetch_all(&h.pool)
    .await
    .expect("events");
    assert!(
        kinds.iter().any(|k| k == "refresh_reused"),
        "reuse must be logged as a security event, got {kinds:?}"
    );

    // Signing in again works: the account is not locked, only its sessions are gone.
    let (status, _) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle, "password": "correct-horse-battery-staple" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_expired_refresh_token_is_rejected_without_killing_the_family() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("expiry").await;
    let token = reg["refresh_token"].as_str().expect("token").to_owned();

    // Past the 30-day TTL.
    h.clock.advance(chrono::Duration::days(31));
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": token }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Expiry alone is not evidence of theft, so the session must not be marked revoked.
    let revoked: Option<String> =
        sqlx::query_scalar("SELECT revoked_reason FROM session WHERE refresh_hash = $1")
            .bind(
                hearth_domain::auth::secret::SecretHash::of(&token)
                    .as_bytes()
                    .as_slice(),
            )
            .fetch_one(&h.pool)
            .await
            .expect("session");
    assert_eq!(revoked, None, "an expired token must not be marked revoked");
}

#[tokio::test]
async fn a_garbage_refresh_token_is_rejected() {
    let h = harness_or_skip!();
    for token in ["", "not-a-token", &"a".repeat(52)] {
        let (status, _) = h
            .post(
                "/v1/auth/refresh",
                serde_json::json!({ "refresh_token": token }),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "accepted {token:?}");
    }
}

// ---------------------------------------------------------------- sessions

#[tokio::test]
async fn an_account_can_enumerate_and_revoke_its_own_sessions() {
    // RECON_SPEC.md §15 Phase 1: "enumerate and revoke their own sessions".
    let h = harness_or_skip!();
    let (reg, handle) = h.register("sessions").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();

    // A second sign-in, so there is something to enumerate.
    let (_, second) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({
                "identifier": handle,
                "password": "correct-horse-battery-staple",
                "device_label": "Second device",
            }),
        )
        .await;
    let second_id = second["session_id"].as_str().expect("id").to_owned();

    let (status, list) = h.get_auth("/v1/auth/sessions", &token).await;
    assert_eq!(status, StatusCode::OK);
    let sessions = list.as_array().expect("array");
    assert_eq!(sessions.len(), 2, "{list}");
    assert_eq!(
        sessions.iter().filter(|s| s["current"] == true).count(),
        1,
        "exactly one session must be marked current: {list}"
    );
    assert!(sessions
        .iter()
        .any(|s| s["device_label"] == "Second device"));

    // Revoke the other one.
    let (status, _) = h
        .delete_auth(&format!("/v1/auth/sessions/{second_id}"), &token)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, list) = h.get_auth("/v1/auth/sessions", &token).await;
    assert_eq!(list.as_array().expect("array").len(), 1, "{list}");

    // The revoked session's refresh token is dead.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": second["refresh_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn one_account_cannot_revoke_anothers_session() {
    let h = harness_or_skip!();
    let (victim, _) = h.register("victim").await;
    let (attacker, _) = h.register("attacker").await;
    let victim_session = victim["session_id"].as_str().expect("id");
    let attacker_token = attacker["access_token"].as_str().expect("token");

    let (status, body) = h
        .delete_auth(
            &format!("/v1/auth/sessions/{victim_session}"),
            attacker_token,
        )
        .await;
    // 404, not 403: confirming the session exists would itself be a disclosure
    // (RECON_SPEC.md §12.6, applied to sessions).
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // And the victim's session still works.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": victim["refresh_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn logout_ends_the_current_session() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("logout").await;
    let access = reg["access_token"].as_str().expect("token");

    let (status, _) = h
        .post_auth("/v1/auth/logout", access, serde_json::json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": reg["refresh_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------- bearer handling

#[tokio::test]
async fn protected_routes_require_a_valid_bearer_token() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("bearer").await;
    let good = reg["access_token"].as_str().expect("token").to_owned();

    // No header at all.
    let (status, body) = h
        .send(
            Request::builder()
                .uri("/v1/me")
                .body(Body::empty())
                .expect("req"),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthenticated");

    for bad in [
        "",
        "Bearer",
        "Bearer ",
        "Basic abc",
        "Bearer not.a.token",
        "token",
    ] {
        let (status, _) = h
            .send(
                Request::builder()
                    .uri("/v1/me")
                    .header("authorization", bad)
                    .body(Body::empty())
                    .expect("req"),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "accepted {bad:?}");
    }

    // The scheme is case-insensitive per RFC 7235.
    let (status, _) = h
        .send(
            Request::builder()
                .uri("/v1/me")
                .header("authorization", format!("bearer {good}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_expired_access_token_is_reported_as_expired() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("expired").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();

    h.clock.advance(
        hearth_domain::auth::token::ACCESS_TTL
            + hearth_domain::auth::token::LEEWAY
            + chrono::Duration::seconds(5),
    );
    let (status, body) = h.get_auth("/v1/me", &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A distinct code from `unauthenticated`, so a client knows to refresh rather than to
    // show a sign-in form.
    assert_eq!(body["error"]["code"], "token_expired");
}

#[tokio::test]
async fn a_token_from_another_deployment_is_rejected() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("foreign").await;
    let account_id: hearth_domain::ids::AccountId = reg["account_id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("parse");
    let session_id: hearth_domain::ids::SessionId = reg["session_id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("parse");

    let other = hearth_domain::auth::token::SigningKey::generate().expect("keygen");
    let forged = other
        .issue(&*h.clock, account_id, session_id, 0)
        .expect("issue");
    let (status, _) = h.get_auth("/v1/me", &forged).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------- profile

#[tokio::test]
async fn me_returns_the_account_and_profile() {
    let h = harness_or_skip!();
    let (reg, handle) = h.register("meread").await;
    let (status, body) = h
        .get_auth("/v1/me", reg["access_token"].as_str().expect("token"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["handle"], handle);
    assert_eq!(body["display_name"], "Test Account");
    assert_eq!(body["mfa_enabled"], false);
    assert_eq!(body["email_verified"], false);
}

#[tokio::test]
async fn profile_patch_distinguishes_absent_from_null() {
    // The `Option<Option<T>>` contract: absent leaves a field alone, explicit null clears it.
    let h = harness_or_skip!();
    let (reg, _) = h.register("patch").await;
    let token = reg["access_token"].as_str().expect("token");

    let (status, body) = h
        .send(
            Request::builder()
                .method("PATCH")
                .uri("/v1/me/profile")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    serde_json::json!({ "bio": "A bio.", "pronouns": "they/them", "display_name": "Renamed" })
                        .to_string(),
                ))
                .expect("req"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["bio"], "A bio.");
    assert_eq!(body["pronouns"], "they/them");
    assert_eq!(body["display_name"], "Renamed");

    // Absent `bio` must leave it alone.
    let (_, body) = h
        .send(
            Request::builder()
                .method("PATCH")
                .uri("/v1/me/profile")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    serde_json::json!({ "pronouns": "she/her" }).to_string(),
                ))
                .expect("req"),
        )
        .await;
    assert_eq!(body["bio"], "A bio.", "absent field must not be cleared");
    assert_eq!(body["pronouns"], "she/her");

    // Explicit null must clear it.
    let (_, body) = h
        .send(
            Request::builder()
                .method("PATCH")
                .uri("/v1/me/profile")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(serde_json::json!({ "bio": null }).to_string()))
                .expect("req"),
        )
        .await;
    assert!(body["bio"].is_null(), "explicit null must clear: {body}");
    assert_eq!(body["pronouns"], "she/her");
}

#[tokio::test]
async fn profile_patch_rejects_spoofing_characters() {
    let h = harness_or_skip!();
    let (reg, _) = h.register("spoof").await;
    let token = reg["access_token"].as_str().expect("token");
    // A right-to-left override in a display name is the classic impersonation trick.
    let (status, body) = h
        .send(
            Request::builder()
                .method("PATCH")
                .uri("/v1/me/profile")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    serde_json::json!({ "display_name": "admin\u{202E}x" }).to_string(),
                ))
                .expect("req"),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "display_name");
}

// ---------------------------------------------------------------- MFA

#[tokio::test]
async fn mfa_enrolment_then_login_requires_a_code() {
    let h = harness_or_skip!();
    let (reg, handle) = h.register("mfa").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();

    // Enrol.
    let (status, body) = h
        .post_auth("/v1/auth/mfa/enroll", &token, serde_json::json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let uri = body["provisioning_uri"].as_str().expect("uri").to_owned();
    assert!(uri.starts_with("otpauth://totp/"), "{uri}");

    // Until confirmed, MFA is still off: a mistyped setup must not lock the account out.
    let (_, me) = h.get_auth("/v1/me", &token).await;
    assert_eq!(
        me["mfa_enabled"], false,
        "enrolment alone must not enable MFA"
    );

    // Read the stored secret the way the server will, and compute the current code.
    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT mfa_secret_enc FROM account WHERE handle = $1::citext")
            .bind(&handle)
            .fetch_one(&h.pool)
            .await
            .expect("secret");
    let secret =
        hearth_domain::auth::mfa::TotpSecret::from_bytes(h.vault.open(&sealed).expect("open"));
    let code = secret.code_at(h.clock.now(), &handle).expect("code");

    // Confirm.
    let (status, body) = h
        .post_auth(
            "/v1/auth/mfa/confirm",
            &token,
            serde_json::json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recovery: Vec<String> = body["recovery_codes"]
        .as_array()
        .expect("codes")
        .iter()
        .map(|c| c.as_str().expect("code").to_owned())
        .collect();
    assert_eq!(
        recovery.len(),
        hearth_domain::auth::mfa::RECOVERY_CODE_COUNT
    );

    // Now a password alone yields a challenge, not a session.
    let (status, body) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle, "password": "correct-horse-battery-staple" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mfa_required"], true, "{body}");
    assert!(
        body.get("access_token").is_none(),
        "password alone must not mint a session"
    );
    let challenge = body["challenge"].as_str().expect("challenge").to_owned();

    // The challenge is not usable as an access token.
    let (status, _) = h.get_auth("/v1/me", &challenge).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a challenge must not authorize requests"
    );

    // A wrong code is refused.
    let (status, _) = h
        .post(
            "/v1/auth/mfa/verify",
            serde_json::json!({ "challenge": challenge, "code": "000000" }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The right code completes the sign-in.
    h.clock.advance(chrono::Duration::seconds(31));
    let code = secret.code_at(h.clock.now(), &handle).expect("code");
    let (status, body) = h
        .post(
            "/v1/auth/mfa/verify",
            serde_json::json!({ "challenge": challenge, "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["access_token"].is_string(), "{body}");

    // Replaying the same code inside the skew window is refused.
    let (status, _) = h
        .post(
            "/v1/auth/mfa/verify",
            serde_json::json!({ "challenge": challenge, "code": code }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a TOTP code must not be replayable within the skew window"
    );
}

#[tokio::test]
async fn a_recovery_code_works_once() {
    let h = harness_or_skip!();
    let (reg, handle) = h.register("recovery").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();

    h.post_auth("/v1/auth/mfa/enroll", &token, serde_json::json!({}))
        .await;
    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT mfa_secret_enc FROM account WHERE handle = $1::citext")
            .bind(&handle)
            .fetch_one(&h.pool)
            .await
            .expect("secret");
    let secret =
        hearth_domain::auth::mfa::TotpSecret::from_bytes(h.vault.open(&sealed).expect("open"));
    let code = secret.code_at(h.clock.now(), &handle).expect("code");
    let (_, body) = h
        .post_auth(
            "/v1/auth/mfa/confirm",
            &token,
            serde_json::json!({ "code": code }),
        )
        .await;
    let recovery = body["recovery_codes"][0].as_str().expect("code").to_owned();

    let challenge = challenge_for(&h, &handle).await;
    let (status, body) = h
        .post(
            "/v1/auth/mfa/verify",
            serde_json::json!({ "challenge": challenge, "code": recovery }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Single-use: the same code must not work twice.
    let challenge = challenge_for(&h, &handle).await;
    let (status, _) = h
        .post(
            "/v1/auth/mfa/verify",
            serde_json::json!({ "challenge": challenge, "code": recovery }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "recovery codes are single-use"
    );
}

#[tokio::test]
async fn enabling_mfa_revokes_other_sessions_but_not_the_current_one() {
    // RECON_SPEC.md §12.1: "Enabling MFA revokes all other sessions."
    let h = harness_or_skip!();
    let (reg, handle) = h.register("mfarevoke").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();

    let (_, other) = h
        .post(
            "/v1/auth/login",
            serde_json::json!({ "identifier": handle, "password": "correct-horse-battery-staple" }),
        )
        .await;

    h.post_auth("/v1/auth/mfa/enroll", &token, serde_json::json!({}))
        .await;
    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT mfa_secret_enc FROM account WHERE handle = $1::citext")
            .bind(&handle)
            .fetch_one(&h.pool)
            .await
            .expect("secret");
    let secret =
        hearth_domain::auth::mfa::TotpSecret::from_bytes(h.vault.open(&sealed).expect("open"));
    let code = secret.code_at(h.clock.now(), &handle).expect("code");
    let (status, _) = h
        .post_auth(
            "/v1/auth/mfa/confirm",
            &token,
            serde_json::json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // The other session is gone.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": other["refresh_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The session that enabled it survives: signing someone out of the device they are
    // holding is a poor reward for turning on a security feature.
    let (status, _) = h
        .post(
            "/v1/auth/refresh",
            serde_json::json!({ "refresh_token": reg["refresh_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "the enrolling session must survive");
}

#[tokio::test]
async fn totp_secrets_are_encrypted_at_rest() {
    let h = harness_or_skip!();
    let (reg, handle) = h.register("atrest").await;
    let token = reg["access_token"].as_str().expect("token").to_owned();
    h.post_auth("/v1/auth/mfa/enroll", &token, serde_json::json!({}))
        .await;

    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT mfa_secret_enc FROM account WHERE handle = $1::citext")
            .bind(&handle)
            .fetch_one(&h.pool)
            .await
            .expect("secret");
    // 24-byte nonce + 20-byte secret + 16-byte tag.
    assert_eq!(sealed.len(), 24 + 20 + 16, "unexpected sealed length");
    let plain = h.vault.open(&sealed).expect("open");
    assert_eq!(plain.len(), 20);
    assert!(
        !sealed.windows(20).any(|w| w == plain.as_slice()),
        "the plaintext secret is visible in the stored column"
    );
}
