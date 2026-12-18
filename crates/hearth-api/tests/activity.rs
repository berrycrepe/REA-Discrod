//! Phase 6: marks, pins, read state and notifications.
//! RECON_SPEC.md §8.4, §8.5, §12.6 rules 5 and 8, §15 Phase 6.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::Actor;

async fn join(h: &common::Harness, who: &Actor, space: &str) {
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/join"),
            &who.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

async fn base_role(h: &common::Harness, owner: &Actor, space: &str) -> String {
    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    roles
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("base role")["id"]
        .as_str()
        .expect("id")
        .to_owned()
}

async fn deny(h: &common::Harness, owner: &Actor, channel: &str, role: &str, caps: &[&str]) {
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{channel}/grants"),
            Some(&owner.access),
            Some(serde_json::json!({
                "subject_kind": "role", "subject_id": role,
                "allow": [], "deny": caps,
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn put(
    h: &common::Harness,
    who: &Actor,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    h.req("PUT", path, Some(&who.access), Some(body), &[]).await
}

async fn mark(
    h: &common::Harness,
    who: &Actor,
    post: &str,
    emoji: &str,
) -> (StatusCode, serde_json::Value) {
    h.req(
        "PUT",
        &format!("/v1/posts/{post}/marks/{emoji}"),
        Some(&who.access),
        None,
        &[],
    )
    .await
}

// ---------------------------------------------------------------- marks

#[tokio::test]
async fn a_mark_is_added_counted_and_removed() {
    let h = harness_or_skip!();
    let owner = h.actor("mk-o").await;
    let other = h.actor("mk-x").await;
    let space = h.space(&owner, "Marks").await;
    join(&h, &other, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "react to me").await;
    let pid = post["id"].as_str().expect("id").to_owned();

    assert_eq!(mark(&h, &owner, &pid, "🙂").await.0, StatusCode::CREATED);
    // The same account adding the same mark twice is a no-op, not an error.
    assert_eq!(mark(&h, &owner, &pid, "🙂").await.0, StatusCode::NO_CONTENT);
    assert_eq!(mark(&h, &other, &pid, "🙂").await.0, StatusCode::CREATED);

    let (status, marks) = h
        .get(&format!("/v1/posts/{pid}/marks"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{marks}");
    let row = &marks.as_array().expect("array")[0];
    assert_eq!(row["emoji"], "🙂");
    assert_eq!(row["count"], 2, "{marks}");
    assert_eq!(row["mine"], true);

    // `mine` is per-asker, not a property of the mark.
    let (_, theirs) = h
        .get(&format!("/v1/posts/{pid}/marks"), &other.access)
        .await;
    assert_eq!(theirs.as_array().expect("array")[0]["mine"], true);

    let (status, _) = h
        .del(&format!("/v1/posts/{pid}/marks/🙂"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, after) = h
        .get(&format!("/v1/posts/{pid}/marks"), &other.access)
        .await;
    assert_eq!(after.as_array().expect("array")[0]["count"], 1, "{after}");
    assert_eq!(after.as_array().expect("array")[0]["mine"], true);
}

#[tokio::test]
async fn the_add_join_split_charges_different_capabilities() {
    // §8.5: adding an emoji nobody has used sets the channel's tone; joining one already
    // there does not. A member with only CH_MARK_JOIN can do the second and not the first.
    let h = harness_or_skip!();
    let owner = h.actor("aj-o").await;
    let joiner = h.actor("aj-j").await;
    let space = h.space(&owner, "AddJoin").await;
    join(&h, &joiner, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_MARK_ADD"]).await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let pid = post["id"].as_str().expect("id").to_owned();

    // A fresh emoji is refused.
    let (status, body) = mark(&h, &joiner, &pid, "🎉").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"]["detail"]["capability"], "CH_MARK_ADD",
        "{body}"
    );

    // The owner puts it there; now joining it is allowed.
    assert_eq!(mark(&h, &owner, &pid, "🎉").await.0, StatusCode::CREATED);
    let (status, body) = mark(&h, &joiner, &pid, "🎉").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (_, marks) = h
        .get(&format!("/v1/posts/{pid}/marks"), &owner.access)
        .await;
    assert_eq!(marks.as_array().expect("array")[0]["count"], 2);
}

#[tokio::test]
async fn a_mark_on_an_invisible_post_is_not_found() {
    let h = harness_or_skip!();
    let owner = h.actor("mi-o").await;
    let outsider = h.actor("mi-x").await;
    let space = h.space(&owner, "Hidden Marks").await;
    join(&h, &outsider, &space).await;
    let room = h.room(&owner, &space, "backstage").await;
    let (_, post) = h.say(&owner, &room, "secret-grue").await;
    let pid = post["id"].as_str().expect("id").to_owned();
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_VIEW"]).await;

    assert_eq!(
        mark(&h, &outsider, &pid, "🙂").await.0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = h
        .get(&format!("/v1/posts/{pid}/marks"), &outsider.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.to_string().contains("secret-grue"), "{body}");
}

#[tokio::test]
async fn a_mark_must_look_like_an_emoji() {
    let h = harness_or_skip!();
    let owner = h.actor("mv-o").await;
    let space = h.space(&owner, "Validation").await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "root").await;
    let pid = post["id"].as_str().expect("id").to_owned();

    for bad in ["a", "99", "hello", "%F0%9F%99%82x"] {
        let (status, body) = mark(&h, &owner, &pid, bad).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "accepted {bad:?}: {body}"
        );
    }
    // A custom reference is fine.
    assert_eq!(
        mark(&h, &owner, &pid, ":party:").await.0,
        StatusCode::CREATED
    );
}

// ---------------------------------------------------------------- pins

#[tokio::test]
async fn pinning_needs_the_capability_and_is_idempotent() {
    let h = harness_or_skip!();
    let owner = h.actor("pn-o").await;
    let member = h.actor("pn-m").await;
    let space = h.space(&owner, "Pins").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "pin me").await;
    let pid = post["id"].as_str().expect("id").to_owned();

    // The base role has no CH_PIN.
    let (status, body) = put(
        &h,
        &member,
        &format!("/v1/channels/{room}/pins/{pid}"),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    assert_eq!(
        put(
            &h,
            &owner,
            &format!("/v1/channels/{room}/pins/{pid}"),
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        put(
            &h,
            &owner,
            &format!("/v1/channels/{room}/pins/{pid}"),
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    let (status, pins) = h
        .get(&format!("/v1/channels/{room}/pins"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{pins}");
    assert_eq!(pins.as_array().expect("array").len(), 1);
    assert_eq!(pins.as_array().expect("array")[0]["post_id"], pid.as_str());

    let (status, _) = h
        .del(&format!("/v1/channels/{room}/pins/{pid}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, pins) = h
        .get(&format!("/v1/channels/{room}/pins"), &member.access)
        .await;
    assert!(pins.as_array().expect("array").is_empty(), "{pins}");
}

#[tokio::test]
async fn a_post_cannot_be_pinned_into_a_channel_it_is_not_in() {
    // Otherwise a visible channel's pin list could point at a post in one the reader cannot
    // see, and rendering it would disclose the body.
    let h = harness_or_skip!();
    let owner = h.actor("px-o").await;
    let space = h.space(&owner, "CrossPin").await;
    let a = h.room(&owner, &space, "room-a").await;
    let b = h.room(&owner, &space, "room-b").await;
    let (_, post) = h.say(&owner, &a, "lives in a").await;
    let pid = post["id"].as_str().expect("id").to_owned();

    let (status, body) = put(
        &h,
        &owner,
        &format!("/v1/channels/{b}/pins/{pid}"),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

// ---------------------------------------------------------------- cursors

#[tokio::test]
async fn unread_and_mention_state_is_shared_across_two_devices() {
    // The Phase 6 headline criterion. Two tokens for one account are two devices.
    let h = harness_or_skip!();
    let owner = h.actor("cv-o").await;
    let reader = h.actor("cv-r").await;
    let phone = h.sign_in_again(&reader).await;

    let space = h.space(&owner, "Devices").await;
    join(&h, &reader, &space).await;
    let room = h.room(&owner, &space, "general").await;
    for i in 0..3 {
        h.say(&owner, &room, &format!("message {i}")).await;
    }

    // The desktop reads to the head.
    let (status, body) = put(
        &h,
        &reader,
        &format!("/v1/channels/{room}/cursor"),
        serde_json::json!({ "read_seq": 3 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["read_seq"], 3);
    assert_eq!(body["unread"], false);

    // The phone, a different token for the same account, sees the same state.
    let (status, mine) = h.get("/v1/me/cursors", &phone.access).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    let row = mine
        .as_array()
        .expect("array")
        .iter()
        .find(|c| c["channel_id"] == room.as_str())
        .expect("the channel's cursor");
    assert_eq!(row["read_seq"], 3, "{mine}");
    assert_eq!(row["unread"], false);

    // A new post makes it unread for both.
    h.say(&owner, &room, "message 3").await;
    for token in [&reader.access, &phone.access] {
        let (_, mine) = h.get("/v1/me/cursors", token).await;
        let row = mine
            .as_array()
            .expect("array")
            .iter()
            .find(|c| c["channel_id"] == room.as_str())
            .expect("cursor");
        assert_eq!(row["unread"], true, "{mine}");
        assert_eq!(row["seq_head"], 4);
    }
}

#[tokio::test]
async fn a_cursor_only_moves_forward_and_is_clamped_to_the_head() {
    let h = harness_or_skip!();
    let owner = h.actor("cf-o").await;
    let space = h.space(&owner, "Forward").await;
    let room = h.room(&owner, &space, "general").await;
    for i in 0..5 {
        h.say(&owner, &room, &format!("m{i}")).await;
    }
    let path = format!("/v1/channels/{room}/cursor");

    assert_eq!(
        put(&h, &owner, &path, serde_json::json!({ "read_seq": 4 }))
            .await
            .1["read_seq"],
        4
    );
    // A device reporting an older position must not unread what was already read.
    assert_eq!(
        put(&h, &owner, &path, serde_json::json!({ "read_seq": 2 }))
            .await
            .1["read_seq"],
        4
    );
    // Past the head is clamped, not stored, or every future post would arrive pre-read.
    let (_, body) = put(&h, &owner, &path, serde_json::json!({ "read_seq": 9_999 })).await;
    assert_eq!(body["read_seq"], 5, "{body}");
    h.say(&owner, &room, "after").await;
    let (_, body) = h.get("/v1/me/cursors", &owner.access).await;
    let row = body
        .as_array()
        .expect("array")
        .iter()
        .find(|c| c["channel_id"] == room.as_str())
        .expect("cursor");
    assert_eq!(
        row["unread"], true,
        "a clamped cursor must not swallow later posts: {body}"
    );
}

#[tokio::test]
async fn a_cursor_for_an_invisible_channel_is_omitted() {
    // §12.6 rule 8, asserted on the body.
    let h = harness_or_skip!();
    let owner = h.actor("ci-o").await;
    let member = h.actor("ci-m").await;
    let space = h.space(&owner, "HiddenCursor").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, "root").await;
    put(
        &h,
        &member,
        &format!("/v1/channels/{room}/cursor"),
        serde_json::json!({ "read_seq": 1 }),
    )
    .await;

    let (_, before) = h.get("/v1/me/cursors", &member.access).await;
    assert!(before.to_string().contains(room.as_str()), "{before}");

    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_VIEW"]).await;

    let (status, after) = h.get("/v1/me/cursors", &member.access).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !after.to_string().contains(room.as_str()),
        "a cursor leaked a channel the member can no longer see: {after}"
    );
}

// ---------------------------------------------------------------- mentions and notifications

#[tokio::test]
async fn a_direct_mention_badges_the_person_named_and_nobody_else() {
    let h = harness_or_skip!();
    let owner = h.actor("mn-o").await;
    let named = h.actor("mn-n").await;
    let bystander = h.actor("mn-b").await;
    let space = h.space(&owner, "Mentions").await;
    join(&h, &named, &space).await;
    join(&h, &bystander, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (status, post) = h
        .say(
            &owner,
            &room,
            &format!("heads up @[{}] please look", named.account_id),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{post}");

    let mentioned = h.mention_count(&named, &room).await;
    assert_eq!(mentioned, 1, "the named account was not badged");
    assert_eq!(
        h.mention_count(&bystander, &room).await,
        0,
        "a bystander was badged"
    );
    assert_eq!(
        h.mention_count(&owner, &room).await,
        0,
        "the author badged themselves"
    );
}

#[tokio::test]
async fn a_bare_at_pings_nobody() {
    let h = harness_or_skip!();
    let owner = h.actor("ba-o").await;
    let other = h.actor("ba-x").await;
    let space = h.space(&owner, "BareAt").await;
    join(&h, &other, &space).await;
    let room = h.room(&owner, &space, "general").await;

    h.say(&owner, &room, "email me @ work, ask @dave, see you @ 5")
        .await;
    assert_eq!(h.mention_count(&other, &room).await, 0);
}

#[tokio::test]
async fn a_mention_in_a_muted_channel_badges_without_delivering() {
    // The second Phase 6 criterion: "a mention in a muted channel behaves per the resolved
    // preference". Hearth's documented semantics are badge-but-do-not-deliver.
    let h = harness_or_skip!();
    let owner = h.actor("mu-o").await;
    let muted = h.actor("mu-m").await;
    let space = h.space(&owner, "Muted").await;
    join(&h, &muted, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let until = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let (status, body) = put(
        &h,
        &muted,
        &format!("/v1/channels/{room}/notify"),
        serde_json::json!({ "muted_until": until }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, resolved) = h
        .get(&format!("/v1/channels/{room}/notify"), &muted.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["muted_now"], true, "{resolved}");
    assert_eq!(
        resolved["from"].as_array().expect("array").len(),
        1,
        "{resolved}"
    );

    h.say(&owner, &room, &format!("@[{}] ping", muted.account_id))
        .await;

    // Badged...
    assert_eq!(
        h.mention_count(&muted, &room).await,
        1,
        "a muted mention must still badge"
    );
    // ...but not queued for delivery.
    assert_eq!(
        h.pending_notifications(&muted).await,
        0,
        "a muted channel must not enqueue a delivery"
    );
}

#[tokio::test]
async fn level_none_stops_the_badge_as_well_as_the_delivery() {
    let h = harness_or_skip!();
    let owner = h.actor("ln-o").await;
    let quiet = h.actor("ln-q").await;
    let space = h.space(&owner, "Silent").await;
    join(&h, &quiet, &space).await;
    let room = h.room(&owner, &space, "general").await;

    put(
        &h,
        &quiet,
        &format!("/v1/channels/{room}/notify"),
        serde_json::json!({ "level": "none" }),
    )
    .await;
    h.say(&owner, &room, &format!("@[{}] ping", quiet.account_id))
        .await;

    assert_eq!(h.mention_count(&quiet, &room).await, 0);
    assert_eq!(h.pending_notifications(&quiet).await, 0);
}

#[tokio::test]
async fn the_most_specific_scope_wins_per_field() {
    let h = harness_or_skip!();
    let owner = h.actor("sc-o").await;
    let member = h.actor("sc-m").await;
    let space = h.space(&owner, "Scopes").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    // Global says "all" and suppress roles; the channel sets only a level.
    put(
        &h,
        &member,
        "/v1/me/notify",
        serde_json::json!({ "level": "all", "suppress_roles": true }),
    )
    .await;
    put(
        &h,
        &member,
        &format!("/v1/channels/{room}/notify"),
        serde_json::json!({ "level": "mentions" }),
    )
    .await;

    let (_, resolved) = h
        .get(&format!("/v1/channels/{room}/notify"), &member.access)
        .await;
    assert_eq!(
        resolved["level"], "mentions",
        "the channel's level must win: {resolved}"
    );
    assert_eq!(
        resolved["suppress_roles"], true,
        "a channel setting only the level must not reset the global suppression: {resolved}"
    );
    let from: Vec<&str> = resolved["from"]
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("str"))
        .collect();
    assert_eq!(from, vec!["global", "channel"], "{resolved}");
}

#[tokio::test]
async fn a_mention_is_never_computed_for_a_channel_the_recipient_cannot_see() {
    // §12.6 rule 8. The badge is a side channel: a count appearing for a hidden room would
    // confirm it exists just as surely as the room's name would.
    let h = harness_or_skip!();
    let owner = h.actor("iv-o").await;
    let member = h.actor("iv-m").await;
    let space = h.space(&owner, "InvisibleMention").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "backstage").await;
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_VIEW"]).await;

    h.say(
        &owner,
        &room,
        &format!("@[{}] you cannot see this", member.account_id),
    )
    .await;

    let (_, cursors) = h.get("/v1/me/cursors", &member.access).await;
    assert!(
        !cursors.to_string().contains(room.as_str()),
        "a mention created a badge for an invisible room: {cursors}"
    );
    assert_eq!(h.pending_notifications(&member).await, 0);
}

#[tokio::test]
async fn broadcast_and_role_mentions_cost_capabilities() {
    let h = harness_or_skip!();
    let owner = h.actor("bc-o").await;
    let member = h.actor("bc-m").await;
    let space = h.space(&owner, "Broadcast").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let base = base_role(&h, &owner, &space).await;

    // The base role holds neither CH_MENTION_BROADCAST nor CH_MENTION_ROLE.
    let (status, body) = h.say(&member, &room, "@all look here").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"]["detail"]["capability"], "CH_MENTION_BROADCAST",
        "{body}"
    );

    let (status, body) = h.say(&member, &room, &format!("&[{base}] hello")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"]["detail"]["capability"], "CH_MENTION_ROLE",
        "{body}"
    );

    // The owner holds both.
    assert_eq!(
        h.say(&owner, &room, "@all look here").await.0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.mention_count(&member, &room).await,
        1,
        "@all must reach the member"
    );
}

#[tokio::test]
async fn suppressing_broadcasts_stops_the_badge_but_not_the_message() {
    let h = harness_or_skip!();
    let owner = h.actor("sb-o").await;
    let member = h.actor("sb-m").await;
    let space = h.space(&owner, "Suppress").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    put(
        &h,
        &member,
        &format!("/v1/channels/{room}/notify"),
        serde_json::json!({ "suppress_broadcast": true }),
    )
    .await;
    let (status, post) = h.say(&owner, &room, "@all announcement").await;
    assert_eq!(status, StatusCode::CREATED, "{post}");

    assert_eq!(
        h.mention_count(&member, &room).await,
        0,
        "a suppressed broadcast must not badge"
    );
    // The post itself is untouched.
    let (_, posts) = h
        .get(&format!("/v1/channels/{room}/posts"), &member.access)
        .await;
    assert!(posts.to_string().contains("announcement"), "{posts}");
}

#[tokio::test]
async fn a_reply_pings_the_quoted_author_unless_they_opted_out() {
    let h = harness_or_skip!();
    let a = h.actor("rp-a").await;
    let b = h.actor("rp-b").await;
    let space = h.space(&a, "Replies").await;
    join(&h, &b, &space).await;
    let room = h.room(&a, &space, "general").await;
    let (_, original) = h.say(&a, &room, "the original").await;
    let oid = original["id"].as_str().expect("id").to_owned();

    let (status, _) = h
        .req(
            "POST",
            &format!("/v1/channels/{room}/posts"),
            Some(&b.access),
            Some(serde_json::json!({ "body": "a reply", "reply_to_id": oid })),
            &[("idempotency-key", &uuid::Uuid::now_v7().to_string())],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        h.mention_count(&a, &room).await,
        1,
        "a reply must ping the quoted author"
    );

    // With reply_pings off, it does not.
    let (status, _) = h
        .req(
            "POST",
            &format!("/v1/channels/{room}/posts"),
            Some(&b.access),
            Some(serde_json::json!({ "body": "quiet reply", "reply_to_id": oid, "reply_pings": false })),
            &[("idempotency-key", &uuid::Uuid::now_v7().to_string())],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        h.mention_count(&a, &room).await,
        1,
        "reply_pings=false still pinged"
    );
}

#[tokio::test]
async fn a_redelivered_notification_job_sends_once() {
    // The third Phase 6 criterion, asserted against the store rather than through HTTP:
    // delivery is a worker's job and has no endpoint.
    let h = harness_or_skip!();
    let owner = h.actor("rd-o").await;
    let named = h.actor("rd-n").await;
    let space = h.space(&owner, "Redeliver").await;
    join(&h, &named, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h
        .say(&owner, &room, &format!("@[{}] hello", named.account_id))
        .await;
    let pid: uuid::Uuid = post["id"].as_str().expect("id").parse().expect("uuid");
    let post_id = hearth_domain::ids::PostId::from_uuid(pid);
    let account = hearth_domain::ids::AccountId::from_uuid(named.account_id.parse().expect("uuid"));
    let now = chrono::Utc::now();

    // One job queued.
    assert_eq!(h.pending_notifications(&named).await, 1);

    // Claiming twice hands this job out once. `claim` is a *global* worker queue, not a
    // per-account one, and these tests share a database -- so the assertion is about this
    // job's presence, never about how many jobs exist.
    let mut tx = h.db().begin().await.expect("tx");
    let first = hearth_store::notify::claim(&mut tx, 200, now)
        .await
        .expect("claim");
    assert!(
        first
            .iter()
            .any(|j| j.post_id == post_id && j.account_id == account),
        "the job was not claimed"
    );
    let mut tx2 = h.db().begin().await.expect("tx");
    let second = hearth_store::notify::claim(&mut tx2, 200, now)
        .await
        .expect("claim");
    assert!(
        !second
            .iter()
            .any(|j| j.post_id == post_id && j.account_id == account),
        "two workers claimed the same job"
    );
    tx2.rollback().await.expect("rollback");
    tx.commit().await.expect("commit");

    // Marking delivered succeeds once and then refuses, which is what makes a redelivery a
    // no-op rather than a second send.
    assert!(
        hearth_store::notify::mark_delivered(h.db(), post_id, account, now)
            .await
            .expect("deliver"),
        "the first delivery should succeed"
    );
    assert!(
        !hearth_store::notify::mark_delivered(h.db(), post_id, account, now)
            .await
            .expect("deliver"),
        "a redelivery must be refused"
    );

    // And enqueueing the same pair again is refused too: idempotent production.
    assert!(
        !hearth_store::notify::enqueue(
            h.db(),
            post_id,
            account,
            hearth_domain::ids::ChannelId::from_uuid(room.parse().expect("uuid")),
            true,
            now,
        )
        .await
        .expect("enqueue"),
        "a repeated fan-out must not queue a second job"
    );
    assert_eq!(h.pending_notifications(&named).await, 0);
}

// ---------------------------------------------------------------- quoted replies (§12.6 r5)

#[tokio::test]
async fn a_quoted_post_the_reader_cannot_see_renders_as_unavailable() {
    // Carried over from Phase 4's done-criteria, asserted on the response body: no author,
    // no body, no timestamp.
    let h = harness_or_skip!();
    let owner = h.actor("qr-o").await;
    let member = h.actor("qr-m").await;
    let space = h.space(&owner, "Quotes").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, original) = h.say(&owner, &room, "secret-grue-original").await;
    let oid = original["id"].as_str().expect("id").to_owned();
    let (status, _) = h
        .req(
            "POST",
            &format!("/v1/channels/{room}/posts"),
            Some(&owner.access),
            Some(serde_json::json!({ "body": "quoting it", "reply_to_id": oid })),
            &[("idempotency-key", &uuid::Uuid::now_v7().to_string())],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // While visible, the preview carries the quoted post.
    let (_, posts) = h
        .get(&format!("/v1/channels/{room}/posts"), &member.access)
        .await;
    let reply = posts["posts"]
        .as_array()
        .expect("array")
        .iter()
        .find(|p| p["reply_to_id"] == oid.as_str())
        .expect("the reply");
    assert_eq!(reply["reply_preview"]["available"], true, "{reply}");
    assert_eq!(reply["reply_preview"]["body"], "secret-grue-original");

    // Delete the quoted post. The reply survives; the preview must not.
    let (status, _) = h.del(&format!("/v1/posts/{oid}"), &owner.access).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, posts) = h
        .get(&format!("/v1/channels/{room}/posts"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    let reply = posts["posts"]
        .as_array()
        .expect("array")
        .iter()
        .find(|p| p["reply_to_id"] == oid.as_str())
        .expect("the reply");
    let preview = &reply["reply_preview"];
    assert_eq!(preview["available"], false, "{preview}");
    assert!(
        preview.get("body").is_none(),
        "a body survived redaction: {preview}"
    );
    assert!(
        preview.get("author_id").is_none(),
        "an author survived redaction: {preview}"
    );
    assert!(
        preview.get("created_at").is_none(),
        "a timestamp survived redaction: {preview}"
    );
    assert!(
        !posts.to_string().contains("secret-grue-original"),
        "the quoted body leaked into the page: {posts}"
    );
}
