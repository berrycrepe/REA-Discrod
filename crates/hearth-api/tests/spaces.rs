//! Phase 2 integration tests. RECON_SPEC.md §15 Phase 2 done-criteria.
//!
//! > **Done when:** two accounts post in a shared room over REST, pagination is stable under
//! > concurrent inserts, and every post has a matching `event` row written in the same
//! > transaction.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::Harness;

// ---------------------------------------------------------------- spaces

#[tokio::test]
async fn a_space_is_created_with_its_owner_already_inside() {
    // The invariant `create_space` exists to hold: owner, base role and membership land
    // together, so the creator is never locked out of what they just made.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;

    let (status, body) = h
        .get(&format!("/v1/spaces/{space_id}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner_id"], owner.account_id);
    assert_eq!(body["gate"], "open");

    let (_, members) = h
        .get(&format!("/v1/spaces/{space_id}/members"), &owner.access)
        .await;
    assert_eq!(members.as_array().expect("array").len(), 1);

    // And a base role exists, or every member would resolve to no capabilities at all.
    let base: i64 = sqlx::query_scalar("SELECT caps FROM role WHERE space_id = $1 AND is_base")
        .bind(uuid::Uuid::parse_str(&space_id).expect("uuid"))
        .fetch_one(&h.pool)
        .await
        .expect("base role");
    assert_eq!(base, hearth_domain::caps::Caps::BASE_DEFAULT.to_i64());
}

#[tokio::test]
async fn a_stranger_cannot_see_that_a_space_exists() {
    // §12.6: a non-member gets `not_found`, not a denial. Confirming existence is the leak.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let stranger = h.actor("stranger").await;
    let space_id = h.space(&owner, "Private Space").await;

    let (status, body) = h
        .get(&format!("/v1/spaces/{space_id}"), &stranger.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    assert!(
        body["error"].get("detail").is_none() || body["error"]["detail"].is_null(),
        "redaction must not leak detail: {body}"
    );

    // Identical response for a space that genuinely does not exist. If these differed, the
    // difference itself would be the disclosure.
    let (status2, body2) = h
        .get(
            &format!("/v1/spaces/{}", uuid::Uuid::now_v7()),
            &stranger.access,
        )
        .await;
    assert_eq!(status2, status);
    assert_eq!(body2["error"]["code"], body["error"]["code"]);
    assert_eq!(body2["error"]["message"], body["error"]["message"]);
}

#[tokio::test]
async fn anyone_can_join_an_open_space_and_nobody_can_join_a_closed_one() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let joiner = h.actor("joiner").await;
    let space_id = h.space(&owner, "Open Space").await;

    let (status, _) = h
        .post(
            &format!("/v1/spaces/{space_id}/join"),
            &joiner.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Idempotent: joining twice is not an error.
    let (status, _) = h
        .post(
            &format!("/v1/spaces/{space_id}/join"),
            &joiner.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, body) = h
        .get(&format!("/v1/spaces/{space_id}"), &joiner.access)
        .await;
    assert_eq!(body["owner_id"], owner.account_id);

    // Close the gate; a new account is refused with a code that says why.
    let (status, _) = h
        .patch(
            &format!("/v1/spaces/{space_id}"),
            &owner.access,
            serde_json::json!({ "gate": "invite_only" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let outsider = h.actor("outsider").await;
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space_id}/join"),
            &outsider.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "gate_unsatisfied");
}

#[tokio::test]
async fn a_member_cannot_rename_or_delete_a_space() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let member = h.actor("member").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &member.access,
        serde_json::json!({}),
    )
    .await;

    // SPACE_EDIT is not in BASE_DEFAULT, and that is the point of the default.
    let (status, body) = h
        .patch(
            &format!("/v1/spaces/{space_id}"),
            &member.access,
            serde_json::json!({ "name": "Renamed" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "cap_denied");
    assert_eq!(body["error"]["detail"]["capability"], "SPACE_EDIT");

    let (status, _) = h
        .del(&format!("/v1/spaces/{space_id}"), &member.access)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The space is untouched.
    let (_, body) = h
        .get(&format!("/v1/spaces/{space_id}"), &owner.access)
        .await;
    assert_eq!(body["name"], "Hearth HQ");
}

#[tokio::test]
async fn deleting_a_space_hides_it_from_everyone() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Doomed").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (status, _) = h
        .del(&format!("/v1/spaces/{space_id}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = h
        .get(&format!("/v1/spaces/{space_id}"), &owner.access)
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "even the owner loses a deleted space"
    );

    // Its rooms go with it. The room row still exists — the delete is soft, so posts are
    // recoverable — but no read path can reach it.
    let (status, _) = h
        .get(&format!("/v1/channels/{room_id}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let surviving: i64 = sqlx::query_scalar("SELECT count(*) FROM channel WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&room_id).expect("uuid"))
        .fetch_one(&h.pool)
        .await
        .expect("count");
    assert_eq!(surviving, 1, "a soft delete must not destroy the row");
}

#[tokio::test]
async fn a_ban_removes_membership_and_blocks_rejoining() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let troublemaker = h.actor("banned").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &troublemaker.access,
        serde_json::json!({}),
    )
    .await;

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space_id}/bans"),
            &owner.access,
            serde_json::json!({ "account_id": troublemaker.account_id, "reason": "spam" }),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // A ban is disclosable — the account already knows, and a silent `not_found` for a space
    // they were reading an hour ago is just confusing.
    let (status, body) = h
        .get(&format!("/v1/spaces/{space_id}"), &troublemaker.access)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "banned");

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space_id}/join"),
            &troublemaker.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Membership is gone, so the ban check and the membership check cannot disagree.
    let (_, members) = h
        .get(&format!("/v1/spaces/{space_id}/members"), &owner.access)
        .await;
    assert_eq!(members.as_array().expect("array").len(), 1);

    // Unbanning restores the ability to join, but not the membership itself.
    let (status, _) = h
        .del(
            &format!("/v1/spaces/{space_id}/bans/{}", troublemaker.account_id),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = h
        .post(
            &format!("/v1/spaces/{space_id}/join"),
            &troublemaker.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn the_owner_cannot_be_banned_or_simply_leave() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space_id}/bans"),
            &owner.access,
            serde_json::json!({ "account_id": owner.account_id }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Leaving would strand the space with an owner who is not a member.
    let (status, body) = h
        .del(
            &format!("/v1/spaces/{space_id}/members/{}", owner.account_id),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

// ---------------------------------------------------------------- rooms

#[tokio::test]
async fn rooms_are_listed_in_shelf_then_position_order() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;

    let (_, shelf) = h
        .post(
            &format!("/v1/spaces/{space_id}/shelves"),
            &owner.access,
            serde_json::json!({ "name": "Text", "position": 0 }),
        )
        .await;
    let shelf_id = shelf["id"].as_str().expect("id").to_owned();

    for (name, position) in [("second", 1), ("first", 0)] {
        let (status, body) = h
            .post(
                &format!("/v1/spaces/{space_id}/rooms"),
                &owner.access,
                serde_json::json!({ "name": name, "shelf_id": shelf_id, "position": position }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    // Unshelved, so it must sort last regardless of creation order.
    h.room(&owner, &space_id, "loose").await;

    let (_, rooms) = h
        .get(&format!("/v1/spaces/{space_id}/rooms"), &owner.access)
        .await;
    let names: Vec<&str> = rooms
        .as_array()
        .expect("array")
        .iter()
        .map(|r| r["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["first", "second", "loose"], "{rooms}");
}

#[tokio::test]
async fn a_member_cannot_create_or_edit_rooms() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let member = h.actor("member").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &member.access,
        serde_json::json!({}),
    )
    .await;

    let (status, _) = h
        .post(
            &format!("/v1/spaces/{space_id}/rooms"),
            &member.access,
            serde_json::json!({ "name": "mine" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = h
        .patch(
            &format!("/v1/channels/{room_id}"),
            &member.access,
            serde_json::json!({ "topic": "hijacked" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // But reading it is fine: that is what BASE_DEFAULT is for.
    let (status, body) = h
        .get(&format!("/v1/channels/{room_id}"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_room_topic_can_be_set_and_cleared() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (_, body) = h
        .patch(
            &format!("/v1/channels/{room_id}"),
            &owner.access,
            serde_json::json!({ "topic": "Tending the fire" }),
        )
        .await;
    assert_eq!(body["topic"], "Tending the fire");

    // Absent leaves it alone.
    let (_, body) = h
        .patch(
            &format!("/v1/channels/{room_id}"),
            &owner.access,
            serde_json::json!({ "name": "hearth" }),
        )
        .await;
    assert_eq!(body["topic"], "Tending the fire");
    assert_eq!(body["name"], "hearth");

    // Explicit null clears it.
    let (_, body) = h
        .patch(
            &format!("/v1/channels/{room_id}"),
            &owner.access,
            serde_json::json!({ "topic": null }),
        )
        .await;
    assert!(body["topic"].is_null(), "{body}");
}

// ---------------------------------------------------------------- posts

#[tokio::test]
async fn two_accounts_post_in_a_shared_room() {
    // RECON_SPEC.md §15 Phase 2, first clause.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let guest = h.actor("guest").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &guest.access,
        serde_json::json!({}),
    )
    .await;

    let (status, first) = h.say(&owner, &room_id, "First.").await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let (status, second) = h.say(&guest, &room_id, "Second.").await;
    assert_eq!(status, StatusCode::CREATED, "{second}");

    // seq is per-channel, dense, and assigned in order.
    assert_eq!(first["seq"], 1);
    assert_eq!(second["seq"], 2);

    let (status, page) = h
        .get(&format!("/v1/channels/{room_id}/posts"), &guest.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let bodies: Vec<&str> = page["posts"]
        .as_array()
        .expect("array")
        .iter()
        .map(|p| p["body"].as_str().expect("body"))
        .collect();
    assert_eq!(bodies, ["First.", "Second."], "pages are oldest-first");
}

#[tokio::test]
async fn a_non_member_can_neither_read_nor_post() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let stranger = h.actor("stranger").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.say(&owner, &room_id, "Members only.").await;

    let (status, body) = h
        .get(&format!("/v1/channels/{room_id}/posts"), &stranger.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");

    let (status, _) = h.say(&stranger, &room_id, "Hello?").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The post count is unchanged.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM post WHERE channel_id = $1")
        .bind(uuid::Uuid::parse_str(&room_id).expect("uuid"))
        .fetch_one(&h.pool)
        .await
        .expect("count");
    assert_eq!(count, 1);
}

#[tokio::test]
async fn posting_requires_an_idempotency_key() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (status, body) = h
        .post(
            &format!("/v1/channels/{room_id}/posts"),
            &owner.access,
            serde_json::json!({ "body": "No key." }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "Idempotency-Key");

    // And it must be a UUID, not any old string.
    let (status, _) = h
        .say_with_key(&owner, &room_id, "Bad key.", "not-a-uuid")
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn an_identical_retry_returns_the_original_post_and_emits_no_second_event() {
    // §13.4. A client that never saw the first response retries blind; it must get the same
    // post back and the channel must not gain a duplicate.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    let key = uuid::Uuid::now_v7().to_string();

    let (status, first) = h.say_with_key(&owner, &room_id, "Once.", &key).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, again) = h.say_with_key(&owner, &room_id, "Once.", &key).await;
    assert_eq!(status, StatusCode::OK, "a replay is 200, not 201: {again}");
    assert_eq!(again["id"], first["id"]);
    assert_eq!(again["seq"], first["seq"]);

    let channel_uuid = uuid::Uuid::parse_str(&room_id).expect("uuid");
    let posts: i64 = sqlx::query_scalar("SELECT count(*) FROM post WHERE channel_id = $1")
        .bind(channel_uuid)
        .fetch_one(&h.pool)
        .await
        .expect("count");
    assert_eq!(posts, 1, "a replay must not create a second post");

    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event WHERE stream_kind = 'channel' AND stream_id = $1 \
         AND kind = 'post.created'",
    )
    .bind(channel_uuid)
    .fetch_one(&h.pool)
    .await
    .expect("count");
    assert_eq!(events, 1, "a replay must not emit a second event");

    // The sequence counter must not have been burnt by the replay, or `seq` would develop
    // gaps that clients reading for resume cannot distinguish from missed pages.
    let head: i64 = sqlx::query_scalar("SELECT seq_head FROM channel WHERE id = $1")
        .bind(channel_uuid)
        .fetch_one(&h.pool)
        .await
        .expect("head");
    assert_eq!(head, 1, "a replay burnt a sequence number");
}

#[tokio::test]
async fn reusing_a_key_with_a_different_body_is_a_mismatch() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    let key = uuid::Uuid::now_v7().to_string();

    let (_, first) = h.say_with_key(&owner, &room_id, "Original.", &key).await;
    let (status, body) = h.say_with_key(&owner, &room_id, "Different.", &key).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "idempotency_mismatch");
    // The original's id is named so a confused client can reconcile rather than guess.
    assert_eq!(body["error"]["detail"]["post_id"], first["id"]);
}

#[tokio::test]
async fn every_post_has_a_matching_event_row() {
    // RECON_SPEC.md §15 Phase 2, third clause: the transactional outbox.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    let channel_uuid = uuid::Uuid::parse_str(&room_id).expect("uuid");

    for i in 0..5 {
        let (status, _) = h.say(&owner, &room_id, &format!("Message {i}")).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    // Every post's id appears in a `post.created` payload on this channel's stream.
    let orphans: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM post p WHERE p.channel_id = $1 AND NOT EXISTS ( \
            SELECT 1 FROM event e \
            WHERE e.stream_kind = 'channel' AND e.stream_id = $1 \
              AND e.kind = 'post.created' \
              AND (e.payload ->> 'post_id')::uuid = p.id)",
    )
    .bind(channel_uuid)
    .fetch_one(&h.pool)
    .await
    .expect("count");
    assert_eq!(orphans, 0, "a post was committed without its event row");

    // Event sequence numbers are dense and start at 1.
    let seqs: Vec<i64> = sqlx::query_scalar(
        "SELECT seq FROM event WHERE stream_kind = 'channel' AND stream_id = $1 ORDER BY seq",
    )
    .bind(channel_uuid)
    .fetch_all(&h.pool)
    .await
    .expect("seqs");
    assert_eq!(
        seqs,
        (1..=5).collect::<Vec<i64>>(),
        "event seq must be dense"
    );

    // Edits and deletes also emit events, on the same stream.
    let (_, post) = h.say(&owner, &room_id, "Edit me").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    h.patch(
        &format!("/v1/posts/{post_id}"),
        &owner.access,
        serde_json::json!({ "body": "Edited" }),
    )
    .await;
    h.del(&format!("/v1/posts/{post_id}"), &owner.access).await;

    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM event WHERE stream_kind = 'channel' AND stream_id = $1 ORDER BY seq",
    )
    .bind(channel_uuid)
    .fetch_all(&h.pool)
    .await
    .expect("kinds");
    assert_eq!(kinds.iter().filter(|k| *k == "post.edited").count(), 1);
    assert_eq!(kinds.iter().filter(|k| *k == "post.deleted").count(), 1);
}

#[tokio::test]
async fn a_rolled_back_post_leaves_no_event_behind() {
    // The other half of the outbox guarantee. A mismatch rolls the transaction back, so the
    // sequence number it allocated and any event it wrote must both vanish.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    let channel_uuid = uuid::Uuid::parse_str(&room_id).expect("uuid");
    let key = uuid::Uuid::now_v7().to_string();

    h.say_with_key(&owner, &room_id, "Original.", &key).await;
    h.say_with_key(&owner, &room_id, "Different.", &key).await; // 409

    let posts: i64 = sqlx::query_scalar("SELECT count(*) FROM post WHERE channel_id = $1")
        .bind(channel_uuid)
        .fetch_one(&h.pool)
        .await
        .expect("count");
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event WHERE stream_kind = 'channel' AND stream_id = $1",
    )
    .bind(channel_uuid)
    .fetch_one(&h.pool)
    .await
    .expect("count");
    assert_eq!((posts, events), (1, 1), "a failed post left debris behind");
}

/// **Multi-threaded on purpose**, added when the invite work showed that the default
/// `#[tokio::test]` runtime is single-threaded: spawned tasks interleave at await points but
/// never genuinely overlap, so a test like this one can pass while the protection it is
/// supposed to exercise does nothing. These inserts now race in earnest.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn pagination_is_stable_under_concurrent_inserts() {
    // RECON_SPEC.md §15 Phase 2, second clause.
    //
    // 40 posts arrive from two accounts with no ordering between them, then the channel is
    // paged backwards. The test asserts that paging sees each `seq` exactly once, with no
    // gaps and no repeats — the property offset pagination cannot provide.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let guest = h.actor("guest").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &guest.access,
        serde_json::json!({}),
    )
    .await;

    let total = 40;
    let mut tasks = Vec::new();
    for i in 0..total {
        let h2 = Harness {
            app: h.app.clone(),
            pool: h.pool.clone(),
            clock: h.clock.clone(),
            vault: h.vault.clone(),
        };
        let who = if i % 2 == 0 {
            owner.clone()
        } else {
            guest.clone()
        };
        let room = room_id.clone();
        tasks.push(tokio::spawn(async move {
            h2.say(&who, &room, &format!("concurrent {i}")).await.0
        }));
    }
    for task in tasks {
        assert_eq!(task.await.expect("join"), StatusCode::CREATED);
    }

    // Page backwards in pages of 7, which divides 40 unevenly on purpose.
    let mut seen: Vec<i64> = Vec::new();
    let mut before: Option<i64> = None;
    for _ in 0..20 {
        let path = match before {
            Some(b) => format!("/v1/channels/{room_id}/posts?limit=7&before={b}"),
            None => format!("/v1/channels/{room_id}/posts?limit=7"),
        };
        let (status, page) = h.get(&path, &owner.access).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let posts = page["posts"].as_array().expect("array");
        if posts.is_empty() {
            break;
        }
        for p in posts {
            seen.push(p["seq"].as_i64().expect("seq"));
        }
        match page["next_before"].as_i64() {
            Some(next) => before = Some(next),
            None => break,
        }
    }

    seen.sort_unstable();
    let expected: Vec<i64> = (1..=total).collect();
    assert_eq!(
        seen, expected,
        "paging must see every seq exactly once, with no gaps or repeats"
    );
}

#[tokio::test]
async fn around_returns_a_window_centred_on_a_post() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    for i in 1..=20 {
        h.say(&owner, &room_id, &format!("post {i}")).await;
    }

    let (status, page) = h
        .get(
            &format!("/v1/channels/{room_id}/posts?around=10&limit=10"),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let seqs: Vec<i64> = page["posts"]
        .as_array()
        .expect("array")
        .iter()
        .map(|p| p["seq"].as_i64().expect("seq"))
        .collect();
    assert!(
        seqs.contains(&10),
        "the anchor must be in the window: {seqs:?}"
    );
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "ascending: {seqs:?}");
    assert!(
        seqs.first().copied().unwrap_or(0) < 10 && seqs.last().copied().unwrap_or(0) > 10,
        "the window must straddle the anchor: {seqs:?}"
    );

    // Combining the two cursors is a validation error, not a silent precedence rule.
    let (status, body) = h
        .get(
            &format!("/v1/channels/{room_id}/posts?around=10&before=5"),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn only_the_author_can_edit_and_a_deleted_post_becomes_a_tombstone() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let guest = h.actor("guest").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &guest.access,
        serde_json::json!({}),
    )
    .await;

    let (_, post) = h.say(&guest, &room_id, "Mine.").await;
    let post_id = post["id"].as_str().expect("id").to_owned();

    // The space owner holds every capability and still cannot rewrite someone's words.
    let (status, body) = h
        .patch(
            &format!("/v1/posts/{post_id}"),
            &owner.access,
            serde_json::json!({ "body": "Not mine." }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "cap_denied");

    let (status, edited) = h
        .patch(
            &format!("/v1/posts/{post_id}"),
            &guest.access,
            serde_json::json!({ "body": "Mine, edited." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["body"], "Mine, edited.");
    assert!(edited["edited_at"].is_string());
    assert_eq!(edited["seq"], post["seq"], "an edit must not move a post");

    // The owner *can* delete it: moderation is removal, not rewriting.
    let (status, _) = h.del(&format!("/v1/posts/{post_id}"), &owner.access).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Idempotent.
    let (status, _) = h.del(&format!("/v1/posts/{post_id}"), &owner.access).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The tombstone keeps its seq and loses its body.
    let (_, page) = h
        .get(&format!("/v1/channels/{room_id}/posts"), &guest.access)
        .await;
    let tomb = &page["posts"].as_array().expect("array")[0];
    assert_eq!(tomb["id"], post["id"]);
    assert!(
        tomb["body"].is_null(),
        "a deleted body must be cleared: {tomb}"
    );
    assert!(tomb["deleted_at"].is_string());

    // And the text is really gone from the database, not merely hidden.
    let body: Option<String> = sqlx::query_scalar("SELECT body FROM post WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&post_id).expect("uuid"))
        .fetch_one(&h.pool)
        .await
        .expect("body");
    assert_eq!(body, None);

    // Editing a tombstone is `gone`, which tells a client to stop retrying.
    let (status, body) = h
        .patch(
            &format!("/v1/posts/{post_id}"),
            &guest.access,
            serde_json::json!({ "body": "Back again." }),
        )
        .await;
    assert_eq!(status, StatusCode::GONE, "{body}");
}

#[tokio::test]
async fn a_reply_must_point_into_the_same_room() {
    // Without this, a reply could quote a post from a room the author cannot see.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_a = h.room(&owner, &space_id, "alpha").await;
    let room_b = h.room(&owner, &space_id, "beta").await;

    let (_, elsewhere) = h.say(&owner, &room_b, "Over here.").await;
    let key = uuid::Uuid::now_v7().to_string();
    let (status, body) = h
        .req(
            "POST",
            &format!("/v1/channels/{room_a}/posts"),
            Some(&owner.access),
            Some(serde_json::json!({ "body": "Reply", "reply_to_id": elsewhere["id"] })),
            &[("idempotency-key", key.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "reply_to_id");

    // A reply within the room is fine, and records what it replies to.
    let (_, target) = h.say(&owner, &room_a, "Original.").await;
    let key = uuid::Uuid::now_v7().to_string();
    let (status, reply) = h
        .req(
            "POST",
            &format!("/v1/channels/{room_a}/posts"),
            Some(&owner.access),
            Some(serde_json::json!({ "body": "Reply", "reply_to_id": target["id"] })),
            &[("idempotency-key", key.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["reply_to_id"], target["id"]);
}

#[tokio::test]
async fn a_muted_member_can_read_but_not_post() {
    // §12.3 step 4, driven through the real stack rather than only the resolver's unit tests.
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let member = h.actor("muted").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &member.access,
        serde_json::json!({}),
    )
    .await;
    h.say(&owner, &room_id, "Welcome.").await;

    let (status, _) = h.say(&member, &room_id, "Hello!").await;
    assert_eq!(status, StatusCode::CREATED, "not muted yet");

    sqlx::query("UPDATE membership SET muted_until = $3 WHERE space_id = $1 AND account_id = $2")
        .bind(uuid::Uuid::parse_str(&space_id).expect("uuid"))
        .bind(uuid::Uuid::parse_str(&member.account_id).expect("uuid"))
        .bind(hearth_domain::clock::Clock::now(&*h.clock) + chrono::Duration::hours(1))
        .execute(&h.pool)
        .await
        .expect("mute");

    let (status, body) = h.say(&member, &room_id, "Still here?").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["capability"], "CH_POST");

    // Reading still works: a mute silences, it does not blind.
    let (status, page) = h
        .get(&format!("/v1/channels/{room_id}/posts"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["posts"].as_array().expect("array").len(), 2);

    // Once it lapses, posting works again with no further action on the mute.
    //
    // The re-login is not incidental: advancing the clock past ACCESS_TTL expires the access
    // token too, so without it this asserts 401 and says nothing about muting.
    h.clock.advance(chrono::Duration::hours(2));
    let (status, fresh) = h
        .req(
            "POST",
            "/v1/auth/login",
            None,
            Some(serde_json::json!({
                "identifier": member.handle,
                "password": common::TEST_PASSWORD,
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    let member = common::Actor {
        access: fresh["access_token"].as_str().expect("token").to_owned(),
        ..member
    };
    let (status, body) = h.say(&member, &room_id, "Back.").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn post_bodies_are_validated() {
    let h = harness_or_skip!();
    let owner = h.actor("owner").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let too_long = "x".repeat(hearth_domain::validate::limits::POST_BODY_MAX + 1);
    let (status, body) = h.say(&owner, &room_id, &too_long).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Exactly at the limit is accepted: an off-by-one here is a bug users would hit.
    let at_limit = "x".repeat(hearth_domain::validate::limits::POST_BODY_MAX);
    let (status, _) = h.say(&owner, &room_id, &at_limit).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = h.say(&owner, &room_id, "   ").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "whitespace is not a message"
    );
}
