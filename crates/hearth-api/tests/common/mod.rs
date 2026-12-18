//! Shared integration-test harness.
//!
//! Skipped unless `HEARTH_TEST_DATABASE_URL` is set. **The named database is written to** —
//! point it at a throwaway. Tests use unique handles and their own spaces, so they run
//! concurrently against one database without a mutex.

// This module is compiled separately into each integration-test binary, and each one uses a
// different subset of it. `dead_code` and `unreachable_pub` therefore fire on items that are
// very much used — just not by the binary currently being compiled.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    dead_code,
    unreachable_pub
)]

pub mod gate;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

pub struct Harness {
    pub app: axum::Router,
    pub pool: hearth_store::PgPool,
    pub clock: Arc<hearth_testkit::FakeClock>,
    pub vault: Arc<hearth_domain::auth::vault::VaultKey>,
}

pub async fn harness() -> Option<Harness> {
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
        database_max_connections: 8,
        migrate_on_start: false,
        request_timeout_ms: 30_000,
        max_concurrency: 64,
        log_filter: "off".to_owned(),
        log_json: false,
        jwt_private_key_pem: None,
        jwt_public_key_pem: None,
        vault_key_base64: None,
        gate_url: None,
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

#[macro_export]
macro_rules! harness_or_skip {
    () => {
        match $crate::common::harness().await {
            Some(h) => h,
            None => {
                eprintln!("skipped: HEARTH_TEST_DATABASE_URL not set");
                return;
            }
        }
    };
}

/// An authenticated test account.
#[derive(Debug, Clone)]
pub struct Actor {
    pub handle: String,
    pub account_id: String,
    pub access: String,
    pub refresh: String,
}

pub const TEST_PASSWORD: &str = "correct-horse-battery-staple";

impl Harness {
    pub async fn send(&self, req: Request<Body>) -> (StatusCode, serde_json::Value) {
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

    /// PUTs raw bytes, for the upload target, which takes a file rather than JSON.
    pub async fn put_bytes(
        &self,
        path: &str,
        content_type: Option<&str>,
        bytes: Vec<u8>,
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("PUT").uri(path);
        if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        self.send(builder.body(Body::from(bytes)).expect("req"))
            .await
    }

    /// GETs a response as bytes plus headers, for the delivery endpoint, whose body is a file
    /// and whose headers are part of what is being asserted.
    pub async fn get_raw(&self, path: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .expect("req");
        let res = self.app.clone().oneshot(req).await.expect("response");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (status, headers, bytes.to_vec())
    }

    /// Forces an asset's scan state, so the `pending` window can be tested without a race.
    pub async fn force_scan_state(&self, asset_id: &str, state: &str, detail: Option<&str>) {
        let id: uuid::Uuid = asset_id.parse().expect("asset id");
        sqlx::query("UPDATE asset SET scan_state = $2::scan_state, scan_detail = $3 WHERE id = $1")
            .bind(id)
            .bind(state)
            .bind(detail)
            .execute(&self.pool)
            .await
            .expect("force scan state");
    }

    /// Whether a membership row exists, read directly.
    ///
    /// Needed where the account cannot see the channel at all, so no endpoint of theirs can
    /// report it — the absence of a row is exactly what such a test must assert.
    pub async fn is_channel_member(&self, channel_id: &str, account_id: &str) -> bool {
        let cid: uuid::Uuid = channel_id.parse().expect("channel id");
        let aid: uuid::Uuid = account_id.parse().expect("account id");
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM channel_member WHERE channel_id = $1 AND account_id = $2",
        )
        .bind(cid)
        .bind(aid)
        .fetch_one(&self.pool)
        .await
        .expect("count")
            > 0
    }

    pub async fn req(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<serde_json::Value>,
        extra: &[(&str, &str)],
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        for (k, v) in extra {
            builder = builder.header(*k, *v);
        }
        let req = match body {
            Some(b) => builder
                .header("content-type", "application/json")
                .body(Body::from(b.to_string()))
                .expect("req"),
            None => builder.body(Body::empty()).expect("req"),
        };
        self.send(req).await
    }

    pub async fn get(&self, path: &str, token: &str) -> (StatusCode, serde_json::Value) {
        self.req("GET", path, Some(token), None, &[]).await
    }

    pub async fn post(
        &self,
        path: &str,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        self.req("POST", path, Some(token), Some(body), &[]).await
    }

    pub async fn patch(
        &self,
        path: &str,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        self.req("PATCH", path, Some(token), Some(body), &[]).await
    }

    pub async fn del(&self, path: &str, token: &str) -> (StatusCode, serde_json::Value) {
        self.req("DELETE", path, Some(token), None, &[]).await
    }

    /// Registers a fresh account.
    pub async fn actor(&self, tag: &str) -> Actor {
        let handle = unique_handle(tag);
        let (status, body) = self
            .req(
                "POST",
                "/v1/auth/register",
                None,
                Some(serde_json::json!({
                    "handle": handle,
                    "password": TEST_PASSWORD,
                    "display_name": "Test Account",
                })),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "register failed: {body}");
        Actor {
            handle,
            account_id: body["account_id"].as_str().expect("id").to_owned(),
            access: body["access_token"].as_str().expect("token").to_owned(),
            refresh: body["refresh_token"].as_str().expect("token").to_owned(),
        }
    }

    /// A second signed-in session for the same account — a second device.
    ///
    /// Signs in again rather than reusing the token, because the Phase 6 criterion is about
    /// two *devices*, and sharing one token would prove nothing about per-session state.
    pub async fn sign_in_again(&self, actor: &Actor) -> Actor {
        let (status, body) = self
            .req(
                "POST",
                "/v1/auth/login",
                None,
                Some(serde_json::json!({
                    "identifier": actor.handle,
                    "password": TEST_PASSWORD,
                })),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "second sign-in failed: {body}");
        Actor {
            handle: actor.handle.clone(),
            account_id: actor.account_id.clone(),
            access: body["access_token"].as_str().expect("token").to_owned(),
            refresh: body["refresh_token"].as_str().expect("token").to_owned(),
        }
    }

    /// The pool, for tests that assert on store-level behaviour with no endpoint.
    pub fn db(&self) -> &hearth_store::PgPool {
        &self.pool
    }

    /// This account's mention badge for one channel, or 0 when there is no cursor.
    ///
    /// Read through `GET /v1/me/cursors`, deliberately: a channel the account cannot see is
    /// omitted there (§12.6 rule 8), so a test that expects 0 for a hidden room is asserting
    /// the rule rather than working around it.
    pub async fn mention_count(&self, actor: &Actor, channel_id: &str) -> i64 {
        let (status, body) = self.get("/v1/me/cursors", &actor.access).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array()
            .expect("array")
            .iter()
            .find(|c| c["channel_id"] == channel_id)
            .and_then(|c| c["mention_count"].as_i64())
            .unwrap_or(0)
    }

    /// Undelivered notification jobs for this account.
    pub async fn pending_notifications(&self, actor: &Actor) -> usize {
        let id = hearth_domain::ids::AccountId::from_uuid(actor.account_id.parse().expect("uuid"));
        hearth_store::notify::pending_for(&self.pool, id, 100)
            .await
            .expect("pending")
            .len()
    }

    /// Creates a space owned by `actor` and returns its id.
    pub async fn space(&self, actor: &Actor, name: &str) -> String {
        let (status, body) = self
            .post(
                "/v1/spaces",
                &actor.access,
                serde_json::json!({ "name": name }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id").to_owned()
    }

    /// Creates a room in `space_id` and returns its id.
    pub async fn room(&self, actor: &Actor, space_id: &str, name: &str) -> String {
        let (status, body) = self
            .post(
                &format!("/v1/spaces/{space_id}/rooms"),
                &actor.access,
                serde_json::json!({ "name": name }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().expect("id").to_owned()
    }

    /// Posts a message, generating a fresh idempotency key.
    pub async fn say(
        &self,
        actor: &Actor,
        room_id: &str,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let key = uuid::Uuid::now_v7().to_string();
        self.say_with_key(actor, room_id, body, &key).await
    }

    pub async fn say_with_key(
        &self,
        actor: &Actor,
        room_id: &str,
        body: &str,
        key: &str,
    ) -> (StatusCode, serde_json::Value) {
        self.req(
            "POST",
            &format!("/v1/channels/{room_id}/posts"),
            Some(&actor.access),
            Some(serde_json::json!({ "body": body })),
            &[("idempotency-key", key)],
        )
        .await
    }
}

/// A handle no other test will produce.
///
/// Uses v4, not v7. A v7 UUID's leading 48 bits are a millisecond timestamp, so slicing its
/// first hex characters yields the *same* string for everything created in the same
/// millisecond — which, with tests running in parallel, is most of them. v4 is random
/// throughout, which is what this needs.
/// A real server on an ephemeral port.
///
/// The in-process router cannot carry a WebSocket, so gateway tests need a listening socket.
/// Port 0 lets the OS choose, which keeps parallel tests from colliding.
pub struct Server {
    pub base: String,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Each test owns its server; aborting on drop keeps a failed test from leaving a
        // listener behind for the rest of the run.
        self.handle.abort();
    }
}

impl Harness {
    /// Binds this harness's router to a real port.
    pub async fn serve(&self) -> Server {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = self.app.clone();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Server {
            base: format!("http://127.0.0.1:{}", addr.port()),
            handle,
        }
    }
}

pub fn unique_handle(tag: &str) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{tag}{}", &id[..16])
}
