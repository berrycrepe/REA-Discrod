//! Invites. RECON_SPEC.md §8.3, §10.1, §8.5 bits 5 and 6.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::{Actor, Harness};

/// Creates a role with the given capability names and assigns it.
async fn grant(h: &Harness, owner: &Actor, space: &str, who: &Actor, caps: &[&str]) {
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/roles"),
            &owner.access,
            serde_json::json!({ "name": format!("R{}", &who.account_id[..8]), "caps": caps }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let role = body["id"].as_str().expect("id").to_owned();

    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/spaces/{space}/members/{}/roles", who.account_id),
            Some(&owner.access),
            Some(serde_json::json!({ "roles": [role] })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Mints an invite as the owner.
async fn mint(h: &Harness, owner: &Actor, space: &str, body: serde_json::Value) -> String {
    let (status, resp) = h
        .post(&format!("/v1/spaces/{space}/invites"), &owner.access, body)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{resp}");
    resp["code"].as_str().expect("code").to_owned()
}

async fn accept(h: &Harness, who: &Actor, code: &str) -> (StatusCode, serde_json::Value) {
    h.post(
        &format!("/v1/invites/{code}/accept"),
        &who.access,
        serde_json::json!({}),
    )
    .await
}

async fn uses_of(h: &Harness, code: &str) -> i32 {
    sqlx::query_scalar::<_, i32>("SELECT uses FROM invite WHERE code = $1")
        .bind(code)
        .fetch_one(&h.pool)
        .await
        .expect("uses")
}

// ------------------------------------------------------------------ the shape of a code

#[tokio::test]
async fn a_minted_code_is_ten_unambiguous_characters() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-own").await;
    let space = h.space(&owner, "Invite Space").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    assert_eq!(code.chars().count(), 10, "{code}");
    for ch in code.chars() {
        assert!(
            ch.is_ascii_digit() || ch.is_ascii_uppercase(),
            "{code} has {ch}"
        );
        assert!(!"ILOU".contains(ch), "{code} has a confusable letter");
    }
}

#[tokio::test]
async fn a_code_is_accepted_however_it_was_retyped() {
    // Codes get read off a screen and typed back, so case, hyphens and the confusable letters
    // must not matter (§8.3's alphabet exists for exactly this).
    let h = harness_or_skip!();
    let owner = h.actor("inv-type").await;
    let joiner = h.actor("inv-type2").await;
    let space = h.space(&owner, "Retyped").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    // Lowercase, and hyphenated in the middle.
    let typed = format!("{}-{}", code[..5].to_lowercase(), code[5..].to_lowercase());
    let (status, body) = accept(&h, &joiner, &typed).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["joined"], true);
}

#[tokio::test]
async fn a_malformed_code_is_not_found_rather_than_a_validation_error() {
    // The code is the only secret an invite has. Answering "that is not a well-formed code"
    // would let someone narrow the search space without ever guessing a real one.
    let h = harness_or_skip!();
    let owner = h.actor("inv-mal").await;
    let _ = h.space(&owner, "Malformed").await;

    for bad in ["short", "0123456789012345", "U123456789", "!!!!!!!!!!"] {
        let (status, _) = h
            .req("GET", &format!("/v1/invites/{bad}"), None, None, &[])
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad} leaked its shape");
    }
}

// ------------------------------------------------------------------ accepting

#[tokio::test]
async fn accepting_an_invite_joins_the_space_and_counts_one_use() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-join").await;
    let joiner = h.actor("inv-join2").await;
    let space = h.space(&owner, "Joinable").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["joined"], true);
    assert_eq!(body["space_id"], space);
    assert_eq!(uses_of(&h, &code).await, 1);

    // And they are really in: the space is now listed for them.
    let (status, body) = h.get("/v1/me/spaces", &joiner.access).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(ids.contains(&space.as_str()), "{body}");
}

#[tokio::test]
async fn accepting_twice_is_not_an_error_and_burns_no_second_use() {
    // A second click on the same link must not cost a seat.
    let h = harness_or_skip!();
    let owner = h.actor("inv-twice").await;
    let joiner = h.actor("inv-twice2").await;
    let space = h.space(&owner, "Twice").await;
    let code = mint(&h, &owner, &space, serde_json::json!({ "max_uses": 2 })).await;

    assert_eq!(accept(&h, &joiner, &code).await.0, StatusCode::OK);
    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["joined"], false,
        "a repeat accept claimed to join again"
    );
    assert_eq!(uses_of(&h, &code).await, 1, "a repeat accept burned a seat");
}

/// **Multi-threaded on purpose.** The default `#[tokio::test]` runtime is single-threaded, so
/// `join_all` interleaves these accepts cooperatively and they never genuinely overlap — this
/// test passed with `FOR UPDATE` deliberately removed until the flavour was changed, which is
/// to say it was proving nothing at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn max_uses_is_exact_even_when_everyone_accepts_at_once() {
    // The reason `accept` takes a row lock. Without it, several accounts reading `uses = 0`
    // would all decide there was room and all get in, and `max_uses` would be a suggestion.
    let h = harness_or_skip!();
    let owner = h.actor("inv-race").await;
    let space = h.space(&owner, "Raced").await;
    let code = mint(&h, &owner, &space, serde_json::json!({ "max_uses": 2 })).await;

    let mut joiners = Vec::new();
    for i in 0..8 {
        joiners.push(h.actor(&format!("inv-race{i}")).await);
    }

    let results =
        futures_util::future::join_all(joiners.iter().map(|j| accept(&h, j, &code))).await;

    let joined = results
        .iter()
        .filter(|(status, body)| *status == StatusCode::OK && body["joined"] == true)
        .count();
    let refused = results
        .iter()
        .filter(|(status, body)| {
            *status == StatusCode::GONE && body["error"]["detail"]["reason"] == "exhausted"
        })
        .count();

    assert_eq!(joined, 2, "{joined} accounts joined a two-use invite");
    assert_eq!(refused, 6, "the rest were not told it was used up");
    assert_eq!(uses_of(&h, &code).await, 2);

    // And the database agrees about who is actually in.
    let members =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM membership WHERE space_id = $1::uuid")
            .bind(&space)
            .fetch_one(&h.pool)
            .await
            .expect("count");
    assert_eq!(members, 3, "owner plus exactly two joiners");
}

#[tokio::test]
async fn an_expired_invite_is_gone_and_says_so() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-exp").await;
    let joiner = h.actor("inv-exp2").await;
    let space = h.space(&owner, "Expiring").await;
    let code = mint(
        &h,
        &owner,
        &space,
        serde_json::json!({ "expires_in_seconds": 60 }),
    )
    .await;

    // Still fine a moment before.
    h.clock.advance(chrono::Duration::seconds(59));
    let (status, body) = h
        .req("GET", &format!("/v1/invites/{code}"), None, None, &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "usable");

    h.clock.advance(chrono::Duration::seconds(1));
    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["error"]["detail"]["reason"], "expired");
}

#[tokio::test]
async fn a_revoked_invite_reports_revocation_not_expiry() {
    // When an invite is both revoked and expired, the deliberate act is the useful answer:
    // "ask for another" and "someone took this away" are different things to be told.
    let h = harness_or_skip!();
    let owner = h.actor("inv-rev").await;
    let joiner = h.actor("inv-rev2").await;
    let space = h.space(&owner, "Revoked").await;
    let code = mint(
        &h,
        &owner,
        &space,
        serde_json::json!({ "expires_in_seconds": 60 }),
    )
    .await;

    assert_eq!(
        h.del(&format!("/v1/invites/{code}"), &owner.access).await.0,
        StatusCode::NO_CONTENT
    );
    h.clock.advance(chrono::Duration::seconds(120));

    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    assert_eq!(body["error"]["detail"]["reason"], "revoked");
}

#[tokio::test]
async fn revoking_twice_still_succeeds_and_keeps_the_first_time() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-rev3").await;
    let space = h.space(&owner, "Twice Revoked").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    assert_eq!(
        h.del(&format!("/v1/invites/{code}"), &owner.access).await.0,
        StatusCode::NO_CONTENT
    );
    let first: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT revoked_at FROM invite WHERE code = $1")
            .bind(&code)
            .fetch_one(&h.pool)
            .await
            .expect("revoked_at");

    h.clock.advance(chrono::Duration::seconds(300));
    assert_eq!(
        h.del(&format!("/v1/invites/{code}"), &owner.access).await.0,
        StatusCode::NO_CONTENT,
        "a repeated revoke should not look like a failure"
    );
    let second: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT revoked_at FROM invite WHERE code = $1")
            .bind(&code)
            .fetch_one(&h.pool)
            .await
            .expect("revoked_at");
    assert_eq!(first, second, "the second revoke moved the recorded time");
}

#[tokio::test]
async fn a_banned_account_cannot_accept_an_invite() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-ban").await;
    let banned = h.actor("inv-ban2").await;
    let space = h.space(&owner, "Banning").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/bans"),
            &owner.access,
            serde_json::json!({ "account_id": banned.account_id }),
        )
        .await;
    assert!(status.is_success(), "{body}");

    let (status, body) = accept(&h, &banned, &code).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "banned");
    assert_eq!(uses_of(&h, &code).await, 0, "a refused accept burned a use");
}

// ------------------------------------------------------------------ gates

#[tokio::test]
async fn an_invite_opens_an_invite_only_space_that_join_refuses() {
    // The whole point of the gate. Phase 2 shipped `/join` refusing `invite_only` with
    // nothing that could satisfy it; this is the other half.
    let h = harness_or_skip!();
    let owner = h.actor("inv-gate").await;
    let joiner = h.actor("inv-gate2").await;
    let space = h.space(&owner, "Closed Space").await;
    let (status, body) = h
        .patch(
            &format!("/v1/spaces/{space}"),
            &owner.access,
            serde_json::json!({ "gate": "invite_only" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The open door is shut.
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/join"),
            &joiner.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "gate_unsatisfied");

    // The invite is not.
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;
    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["joined"], true);
}

#[tokio::test]
async fn an_invite_does_not_bypass_the_verified_email_gate() {
    // `verified_email` is a fact about the account, not about reachability, so a code must
    // not satisfy it — otherwise the gate is decorative.
    let h = harness_or_skip!();
    let owner = h.actor("inv-ver").await;
    let joiner = h.actor("inv-ver2").await;
    let space = h.space(&owner, "Verified Only").await;
    let (status, body) = h
        .patch(
            &format!("/v1/spaces/{space}"),
            &owner.access,
            serde_json::json!({ "gate": "verified_email" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let code = mint(&h, &owner, &space, serde_json::json!({})).await;
    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "gate_unsatisfied");
    assert_eq!(body["error"]["detail"]["gate"], "verified_email");
    assert_eq!(uses_of(&h, &code).await, 0);

    // Verified, the same code works.
    sqlx::query("UPDATE account SET email = $2, email_verified = TRUE WHERE id = $1::uuid")
        .bind(&joiner.account_id)
        .bind(format!("{}@example.test", joiner.handle))
        .execute(&h.pool)
        .await
        .expect("verify");
    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["joined"], true);
}

// ------------------------------------------------------------------ authorization

#[tokio::test]
async fn an_ordinary_member_cannot_mint_an_invite() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-cap").await;
    let member = h.actor("inv-cap2").await;
    let space = h.space(&owner, "Capability").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;
    assert_eq!(accept(&h, &member, &code).await.0, StatusCode::OK);

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/invites"),
            &member.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "cap_denied");
    assert_eq!(body["error"]["detail"]["capability"], "INVITE_CREATE");
}

#[tokio::test]
async fn revoking_someone_elses_invite_needs_invite_manage() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-mgr").await;
    let creator = h.actor("inv-mgr2").await;
    let space = h.space(&owner, "Managed").await;

    let owners_code = mint(&h, &owner, &space, serde_json::json!({})).await;
    assert_eq!(accept(&h, &creator, &owners_code).await.0, StatusCode::OK);
    grant(&h, &owner, &space, &creator, &["INVITE_CREATE"]).await;

    // Their own: allowed with INVITE_CREATE alone.
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/invites"),
            &creator.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let own = body["code"].as_str().expect("code").to_owned();
    assert_eq!(
        h.del(&format!("/v1/invites/{own}"), &creator.access)
            .await
            .0,
        StatusCode::NO_CONTENT
    );

    // The owner's: refused.
    let (status, body) = h
        .del(&format!("/v1/invites/{owners_code}"), &creator.access)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["capability"], "INVITE_MANAGE");
}

#[tokio::test]
async fn listing_shows_your_own_invites_until_you_can_manage_them_all() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-list").await;
    let creator = h.actor("inv-list2").await;
    let space = h.space(&owner, "Listing").await;

    let owners_code = mint(&h, &owner, &space, serde_json::json!({})).await;
    assert_eq!(accept(&h, &creator, &owners_code).await.0, StatusCode::OK);
    grant(&h, &owner, &space, &creator, &["INVITE_CREATE"]).await;
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/invites"),
            &creator.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let own = body["code"].as_str().expect("code").to_owned();

    let codes = |body: &serde_json::Value| -> Vec<String> {
        body.as_array()
            .expect("array")
            .iter()
            .filter_map(|i| i["code"].as_str().map(ToOwned::to_owned))
            .collect()
    };

    // INVITE_CREATE alone: only mine.
    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/invites"), &creator.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = codes(&body);
    assert!(seen.contains(&own), "{body}");
    assert!(
        !seen.contains(&owners_code),
        "an invite someone else made was listed without INVITE_MANAGE"
    );

    // The owner sees both.
    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/invites"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = codes(&body);
    assert!(seen.contains(&own) && seen.contains(&owners_code), "{body}");
}

// ------------------------------------------------------------------ the preview

#[tokio::test]
async fn the_preview_needs_no_account_and_shows_only_what_a_visitor_needs() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-prev").await;
    let space = h.space(&owner, "Previewed").await;
    let room = h.room(&owner, &space, "lobby").await;
    let code = mint(
        &h,
        &owner,
        &space,
        serde_json::json!({ "channel_id": room, "max_uses": 5 }),
    )
    .await;

    // No Authorization header at all.
    let (status, body) = h
        .req("GET", &format!("/v1/invites/{code}"), None, None, &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["space_name"], "Previewed");
    assert_eq!(body["channel_name"], "lobby");
    assert_eq!(body["member_count"], 1);
    assert_eq!(body["state"], "usable");
    assert_eq!(body["gate"], "open");

    // What it must not say. `uses`/`max_uses` would tell an unauthenticated caller how fast
    // the space is growing, and the creator's identity is nobody's business before joining.
    for hidden in ["uses", "max_uses", "by_account_id", "revoked_at"] {
        assert!(
            body.get(hidden).is_none(),
            "preview leaked {hidden}: {body}"
        );
    }
}

#[tokio::test]
async fn an_unknown_code_is_not_found_and_a_deleted_space_takes_its_invites_with_it() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-del").await;
    let space = h.space(&owner, "Doomed").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    assert_eq!(
        h.req("GET", "/v1/invites/ZZZZZZZZZZ", None, None, &[])
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        h.del(&format!("/v1/spaces/{space}"), &owner.access).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, _) = h
        .req("GET", &format!("/v1/invites/{code}"), None, None, &[])
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an invite outlived the space it was for"
    );
}

// ------------------------------------------------------------------ targeting a room

#[tokio::test]
async fn an_invite_cannot_point_at_a_room_in_another_space() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-x").await;
    let mine = h.space(&owner, "Mine").await;
    let other = h.space(&owner, "Other").await;
    let elsewhere = h.room(&owner, &other, "elsewhere").await;

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{mine}/invites"),
            &owner.access,
            serde_json::json!({ "channel_id": elsewhere }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn an_invite_carries_its_room_through_to_acceptance() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-room").await;
    let joiner = h.actor("inv-room2").await;
    let space = h.space(&owner, "Targeted").await;
    let room = h.room(&owner, &space, "welcome").await;
    let code = mint(
        &h,
        &owner,
        &space,
        serde_json::json!({ "channel_id": room }),
    )
    .await;

    let (status, body) = accept(&h, &joiner, &code).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["channel_id"], room);
}

// ------------------------------------------------------------------ validation and audit

#[tokio::test]
async fn nonsense_limits_are_refused_before_a_code_is_minted() {
    let h = harness_or_skip!();
    let owner = h.actor("inv-val").await;
    let space = h.space(&owner, "Validated").await;

    for (field, body) in [
        ("max_uses", serde_json::json!({ "max_uses": 0 })),
        ("max_uses", serde_json::json!({ "max_uses": -1 })),
        (
            "expires_in_seconds",
            serde_json::json!({ "expires_in_seconds": 0 }),
        ),
        (
            "expires_in_seconds",
            // Over the 30-day ceiling: far more likely a unit mix-up than an intention.
            serde_json::json!({ "expires_in_seconds": 60 * 60 * 24 * 365 }),
        ),
    ] {
        let (status, resp) = h
            .post(&format!("/v1/spaces/{space}/invites"), &owner.access, body)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{resp}");
        assert_eq!(resp["error"]["detail"]["field"], field, "{resp}");
    }

    let count =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM invite WHERE space_id = $1::uuid")
            .bind(&space)
            .fetch_one(&h.pool)
            .await
            .expect("count");
    assert_eq!(count, 0, "a refused request still minted a code");
}

#[tokio::test]
async fn the_audit_log_records_the_invite_without_recording_a_usable_code() {
    // Someone holding AUDIT_VIEW but not INVITE_CREATE must not be able to lift a live invite
    // out of the log and hand it round.
    let h = harness_or_skip!();
    let owner = h.actor("inv-audit").await;
    let space = h.space(&owner, "Audited").await;
    let code = mint(&h, &owner, &space, serde_json::json!({})).await;

    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/audit"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let text = body.to_string();
    assert!(text.contains("invite.create"), "{body}");
    assert!(
        !text.contains(&code),
        "the audit log carries a usable invite code"
    );
    assert!(
        text.contains(&code[..4]),
        "the audit log does not identify which invite: {body}"
    );
}

#[tokio::test]
async fn joining_a_verified_email_space_needs_a_verified_email_not_an_invite() {
    // Phase 2 turned every non-open gate away because nothing could satisfy either. Invites
    // made `invite_only` satisfiable, so leaving `verified_email` refusing outright would be
    // two behaviours for one rule — `/join` and `accept` now agree.
    let h = harness_or_skip!();
    let owner = h.actor("inv-vjoin").await;
    let joiner = h.actor("inv-vjoin2").await;
    let space = h.space(&owner, "Verify To Join").await;
    let (status, body) = h
        .patch(
            &format!("/v1/spaces/{space}"),
            &owner.access,
            serde_json::json!({ "gate": "verified_email" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let path = format!("/v1/spaces/{space}/join");
    let (status, body) = h.post(&path, &joiner.access, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["gate"], "verified_email");

    sqlx::query("UPDATE account SET email = $2, email_verified = TRUE WHERE id = $1::uuid")
        .bind(&joiner.account_id)
        .bind(format!("{}@example.test", joiner.handle))
        .execute(&h.pool)
        .await
        .expect("verify");

    let (status, body) = h.post(&path, &joiner.access, serde_json::json!({})).await;
    assert!(status.is_success(), "{body}");
}
