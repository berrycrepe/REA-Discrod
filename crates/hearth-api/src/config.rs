//! Layered configuration: file, then environment. RECON_SPEC.md §9.2.
//!
//! Environment wins over file, so a container can override anything without a rebuild.
//! There is no hardcoded fallback for the database URL: a server that silently connects to
//! the wrong database is worse than one that refuses to start.

use std::net::SocketAddr;

use figment::providers::{Env, Format, Toml};
use figment::Figment;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct Config {
    /// Where the HTTP server listens.
    #[serde(default = "default_bind")]
    pub bind: SocketAddr,
    pub database_url: String,
    #[serde(default = "default_max_connections")]
    pub database_max_connections: u32,
    /// Apply pending migrations at startup.
    ///
    /// Convenient for development and single-instance deployments. A multi-instance rollout
    /// usually wants migrations as a separate step, so this is a switch rather than a
    /// hardcoded behavior.
    #[serde(default = "default_true")]
    pub migrate_on_start: bool,
    /// Request timeout in milliseconds, enforced by middleware.
    #[serde(default = "default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    /// Maximum concurrent in-flight requests. A load-shedding bound: past this, requests are
    /// refused promptly rather than queued into a latency collapse.
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: usize,
    /// `tracing` filter, e.g. `info,hearth_api=debug`.
    #[serde(default = "default_log_filter")]
    pub log_filter: String,
    /// Emit logs as JSON. Off for a terminal, on in deployment.
    #[serde(default)]
    pub log_json: bool,

    /// Ed25519 private key (PKCS#8 PEM) for signing access tokens.
    ///
    /// Absent in development, where an ephemeral keypair is generated at startup and every
    /// token is invalidated by a restart. The server says so loudly rather than hiding it.
    #[serde(default)]
    pub jwt_private_key_pem: Option<String>,
    /// Matching public key (SPKI PEM). Required when `jwt_private_key_pem` is set.
    #[serde(default)]
    pub jwt_public_key_pem: Option<String>,
    /// 32-byte base64 key for encrypting TOTP secrets at rest.
    ///
    /// Also generated ephemerally in development — which makes already-enrolled TOTP secrets
    /// undecryptable after a restart, so development accounts must re-enrol.
    #[serde(default)]
    pub vault_key_base64: Option<String>,
    /// Where clients should reconnect, advertised in the gateway's `HELLO`.
    ///
    /// Normally unset — a client reconnects to wherever it already was. It exists so a
    /// draining instance can point clients elsewhere before closing 4503 (§10.3).
    #[serde(default)]
    pub gate_url: Option<String>,

    /// Use deliberately weak password hashing.
    ///
    /// For integration tests only, where real Argon2 parameters would dominate the runtime.
    /// Refused unless `bind` is loopback, so it cannot be switched on in a deployment by a
    /// stray environment variable.
    #[serde(default)]
    pub insecure_fast_hashing: bool,

    /// Directory holding uploaded bytes. RECON_SPEC.md §15 Phase 8.
    ///
    /// Must not sit inside a directory the server also serves as static files; nothing here
    /// can check that, so it is stated rather than assumed. An object-store backend replaces
    /// this setting rather than extending it.
    #[serde(default = "default_media_root")]
    pub media_root: String,

    /// Run the background jobs inside this process. RECON_SPEC.md §9.3.
    ///
    /// Default **on**, because with the in-process bus this is the only place the jobs can
    /// run and reach the gateway's subscribers. Turn it off when running
    /// `hearth-worker` as its own process against a shared bus — leaving both on is not
    /// unsafe (every job is idempotent and safe under concurrency) but it doubles the work.
    #[serde(default = "default_true")]
    pub worker_in_process: bool,
}

fn default_media_root() -> String {
    "./data/media".to_owned()
}

impl Config {
    /// Password hashing policy, honouring the test escape hatch.
    ///
    /// The loopback check is the guard: a misconfigured container cannot weaken password
    /// hashing without also making itself unreachable.
    #[must_use]
    pub fn password_policy(&self) -> hearth_domain::auth::password::Policy {
        if self.insecure_fast_hashing && self.bind.ip().is_loopback() {
            tracing::warn!("insecure_fast_hashing is ON: password hashing is not secure");
            hearth_domain::auth::password::Policy::INSECURE_FOR_TESTS
        } else {
            if self.insecure_fast_hashing {
                tracing::error!(
                    "insecure_fast_hashing requested but bind is not loopback; ignoring it"
                );
            }
            hearth_domain::auth::password::Policy::CURRENT
        }
    }
}

fn default_bind() -> SocketAddr {
    // Loopback, not 0.0.0.0: a development server must not be reachable from the network
    // by default. Deployment sets this explicitly.
    ([127, 0, 0, 1], 8080).into()
}
const fn default_max_connections() -> u32 {
    16
}
const fn default_true() -> bool {
    true
}
const fn default_request_timeout_ms() -> u64 {
    30_000
}
const fn default_max_concurrency() -> usize {
    1_024
}
fn default_log_filter() -> String {
    "info".to_owned()
}

impl Config {
    /// Loads `hearth.toml` (if present) then `HEARTH_*` environment variables.
    ///
    /// The error is boxed because `figment::Error` is large and this sits on a `Result` that
    /// propagates to `main`; an unboxed variant would inflate every `Result` along the way.
    pub fn load() -> Result<Self, Box<figment::Error>> {
        Figment::new()
            .merge(Toml::file("hearth.toml"))
            .merge(Env::prefixed("HEARTH_").split("__"))
            .extract()
            .map_err(Box::new)
    }
}

#[cfg(test)]
// `figment::Jail::expect_with` dictates the closure's return type, so the large-Err lint
// cannot be satisfied here without boxing inside a signature we do not own.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;

    #[test]
    fn env_supplies_required_values_and_defaults_fill_the_rest() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("HEARTH_DATABASE_URL", "postgres://localhost/hearth_test");
            let cfg = Config::load().map_err(|e| *e)?;
            assert_eq!(cfg.database_url, "postgres://localhost/hearth_test");
            assert_eq!(cfg.bind, default_bind());
            assert!(cfg.migrate_on_start);
            assert!(!cfg.log_json);
            Ok(())
        });
    }

    #[test]
    fn missing_database_url_is_a_hard_failure() {
        // No fallback, deliberately: a server that defaults to some other database is worse
        // than one that will not start.
        figment::Jail::expect_with(|jail| {
            jail.set_env("HEARTH_BIND", "\"127.0.0.1:9999\"");
            assert!(Config::load().is_err());
            Ok(())
        });
    }

    #[test]
    fn env_overrides_file() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "hearth.toml",
                "database_url = \"postgres://file/db\"\nlog_filter = \"warn\"\n",
            )?;
            jail.set_env("HEARTH_DATABASE_URL", "postgres://env/db");
            let cfg = Config::load().map_err(|e| *e)?;
            assert_eq!(cfg.database_url, "postgres://env/db");
            // Untouched file values survive.
            assert_eq!(cfg.log_filter, "warn");
            Ok(())
        });
    }

    #[test]
    fn fast_hashing_is_refused_off_loopback() {
        // The guard that keeps a stray env var from weakening production password hashing.
        let base = |bind: &str, fast: bool| Config {
            bind: bind.parse().expect("addr"),
            database_url: "postgres://x/y".to_owned(),
            database_max_connections: 1,
            migrate_on_start: false,
            request_timeout_ms: 1000,
            max_concurrency: 1,
            log_filter: "off".to_owned(),
            log_json: false,
            jwt_private_key_pem: None,
            jwt_public_key_pem: None,
            vault_key_base64: None,
            gate_url: None,
            insecure_fast_hashing: fast,
            media_root: "./data/media".to_owned(),
            worker_in_process: false,
        };
        use hearth_domain::auth::password::Policy;
        assert_eq!(
            base("127.0.0.1:8080", true).password_policy(),
            Policy::INSECURE_FOR_TESTS
        );
        assert_eq!(
            base("0.0.0.0:8080", true).password_policy(),
            Policy::CURRENT
        );
        assert_eq!(
            base("127.0.0.1:8080", false).password_policy(),
            Policy::CURRENT
        );
    }

    #[test]
    fn default_bind_is_loopback() {
        assert!(default_bind().ip().is_loopback());
    }
}
