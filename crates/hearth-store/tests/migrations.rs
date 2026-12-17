//! Migration integration tests.
//!
//! Skipped unless `HEARTH_TEST_DATABASE_URL` is set, so `cargo test` stays runnable with no
//! database. CI sets it; see `.github/workflows/ci.yml`.
//!
//! The database named is **dropped and recreated per run**, so point it at a throwaway.

#![allow(clippy::expect_used, clippy::unwrap_used)]

fn url() -> Option<String> {
    std::env::var("HEARTH_TEST_DATABASE_URL").ok()
}

#[tokio::test]
async fn migrations_apply_to_an_empty_database_and_are_idempotent() {
    let Some(url) = url() else {
        eprintln!("skipped: HEARTH_TEST_DATABASE_URL not set");
        return;
    };

    let pool = hearth_store::connect(&hearth_store::PoolConfig::new(&url))
        .await
        .expect("connect");

    // Start from nothing, so the test proves the migration works on a fresh database rather
    // than on whatever the last run left behind.
    // Two calls, not one semicolon-separated string: `query` prepares the statement, and a
    // prepared statement cannot carry multiple commands.
    for stmt in ["DROP SCHEMA public CASCADE", "CREATE SCHEMA public"] {
        hearth_store::sqlx::query(stmt)
            .execute(&pool)
            .await
            .expect("reset schema");
    }

    hearth_store::migrate(&pool).await.expect("first apply");

    // Re-running must be a no-op. sqlx records applied versions and checksums each file, so
    // this also fails if someone edits a migration that has already shipped — which is the
    // failure mode worth catching in CI rather than in deployment.
    hearth_store::migrate(&pool).await.expect("second apply");

    let tables: i64 = hearth_store::sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public'",
    )
    .fetch_one(&pool)
    .await
    .expect("count tables");
    // 26 application tables + sqlx's own _sqlx_migrations.
    assert!(
        tables >= 26,
        "expected the full schema, found {tables} tables"
    );

    // The pieces the schema's correctness actually hinges on (RECON_SPEC.md §8.3).
    for (kind, name) in [
        ("constraint", "ck_grant_disjoint"),
        ("constraint", "fk_channel_root_post"),
        ("constraint", "ck_channel_shape"),
        ("constraint", "ck_block_not_self"),
        ("index", "ux_role_rank"),
        ("index", "ux_post_channel_seq"),
        ("index", "ux_post_idem"),
    ] {
        let found: i64 = match kind {
            "constraint" => hearth_store::sqlx::query_scalar(
                "SELECT count(*) FROM pg_constraint WHERE conname = $1",
            ),
            _ => hearth_store::sqlx::query_scalar(
                "SELECT count(*) FROM pg_indexes WHERE indexname = $1",
            ),
        }
        .bind(name)
        .fetch_one(&pool)
        .await
        .expect("lookup");
        assert_eq!(found, 1, "{kind} {name} missing");
    }

    hearth_store::ping(&pool).await.expect("ping");
}
