//! Phase 5: chats, threads and blocking. RECON_SPEC.md §12.5, §12.5.1, §12.5.2.
//!
//! Every non-disclosure test here asserts on the **response body**. A `'members'` thread that
//! comes back in a 200-with-too-many-entries is still disclosed, and a status assertion would
//! not notice.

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

async fn open_chat(
    h: &common::Harness,
    who: &Actor,
    others: &[&Actor],
) -> (StatusCode, serde_json::Value) {
    let ids: Vec<&str> = others.iter().map(|a| a.account_id.as_str()).collect();
    h.post(
        "/v1/chats",
        &who.access,
        serde_json::json!({ "participant_ids": ids }),
    )
    .await
}

async fn start_thread(
    h: &common::Harness,
    who: &Actor,
    post_id: &str,
    access: &str,
) -> (StatusCode, serde_json::Value) {
    h.post(
        &format!("/v1/posts/{post_id}/thread"),
        &who.access,
        serde_json::json!({ "name": "A thread", "access": access }),
    )
    .await
}

// ---------------------------------------------------------------- chats

#[tokio::test]
async fn opening_a_one_to_one_twice_returns_the_same_chat() {
    let h = harness_or_skip!();
    let a = h.actor("c1a").await;
    let b = h.actor("c1b").await;

    let (status, first) = open_chat(&h, &a, &[&b]).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["participant_ids"].as_array().expect("array").len(), 2);

    // The other side opening it, which is the case the digest's sorting exists for.
    let (status, second) = open_chat(&h, &b, &[&a]).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["id"], first["id"], "the pair must dedupe");
    assert_eq!(second["existing"], true);
}

#[tokio::test]
async fn two_group_chats_with_the_same_members_are_different_conversations() {
    // Deliberately not deduped: a group with the same people is a new conversation, which is
    // what people expect of a group and not of a one-to-one.
    let h = harness_or_skip!();
    let a = h.actor("g1a").await;
    let b = h.actor("g1b").await;
    let c = h.actor("g1c").await;

    let (status, first) = open_chat(&h, &a, &[&b, &c]).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let (status, second) = open_chat(&h, &a, &[&b, &c]).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_ne!(first["id"], second["id"]);
}

#[tokio::test]
async fn a_chat_is_unreachable_from_every_space_role_including_the_owner() {
    // The headline Phase 5 criterion. A chat has no space, so there is no role, grant or
    // ownership that can reach it.
    let h = harness_or_skip!();
    let owner = h.actor("ch-o").await;
    let a = h.actor("ch-a").await;
    let b = h.actor("ch-b").await;

    // The owner's space contains both participants and the owner holds every capability.
    let space = h.space(&owner, "Everything").await;
    join(&h, &a, &space).await;
    join(&h, &b, &space).await;

    let (_, chat) = open_chat(&h, &a, &[&b]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    let (status, _) = h.say(&a, &chat_id, "private").await;
    assert_eq!(status, StatusCode::CREATED);

    for route in [
        format!("/v1/channels/{chat_id}"),
        format!("/v1/channels/{chat_id}/posts"),
        format!("/v1/channels/{chat_id}/effective-caps"),
    ] {
        let (status, body) = h.get(&route, &owner.access).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route} leaked: {body}");
        assert!(
            !body.to_string().contains("private"),
            "{route} leaked the message: {body}"
        );
    }

    // And the owner cannot post into it either.
    let (status, _) = h.say(&owner, &chat_id, "let me in").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // It is absent from the owner's own chat list.
    let (_, mine) = h.get("/v1/me/chats", &owner.access).await;
    assert!(
        !mine.to_string().contains(&chat_id),
        "the chat leaked into a non-participant's list: {mine}"
    );
}

#[tokio::test]
async fn a_chat_needs_at_least_one_other_account_and_at_most_sixteen() {
    let h = harness_or_skip!();
    let a = h.actor("sz").await;

    let (status, body) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [] }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Naming only yourself collapses to one participant after dedupe.
    let (status, body) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [a.account_id] }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let too_many: Vec<String> = (0..16).map(|_| uuid::Uuid::now_v7().to_string()).collect();
    let (status, body) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": too_many }),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn a_one_to_one_cannot_be_grown_into_a_group() {
    // Adding a third account would break the chat_key digest, which covers the original pair
    // — the chat would be reachable again as a "new" one-to-one while also being a group.
    let h = harness_or_skip!();
    let a = h.actor("gr-a").await;
    let b = h.actor("gr-b").await;
    let c = h.actor("gr-c").await;

    let (_, chat) = open_chat(&h, &a, &[&b]).await;
    let chat_id = chat["id"].as_str().expect("id");

    let (status, body) = h
        .post(
            &format!("/v1/channels/{chat_id}/members/{}", c.account_id),
            &a.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn leaving_a_group_chat_is_permanent_for_you_and_leaves_it_standing() {
    let h = harness_or_skip!();
    let a = h.actor("lv-a").await;
    let b = h.actor("lv-b").await;
    let c = h.actor("lv-c").await;

    let (_, chat) = open_chat(&h, &a, &[&b, &c]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    h.say(&a, &chat_id, "hello all").await;

    let (status, _) = h
        .del(&format!("/v1/channels/{chat_id}/membership"), &a.access)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Gone for them, in the §12.6 sense.
    let (status, _) = h
        .get(&format!("/v1/channels/{chat_id}/posts"), &a.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Still there for everyone else.
    let (status, body) = h
        .get(&format!("/v1/channels/{chat_id}/posts"), &b.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("hello all"), "{body}");
}

// ---------------------------------------------------------------- blocking

#[tokio::test]
async fn a_block_makes_a_one_to_one_read_only_in_both_directions() {
    let h = harness_or_skip!();
    let a = h.actor("bl-a").await;
    let b = h.actor("bl-b").await;

    let (_, chat) = open_chat(&h, &a, &[&b]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    h.say(&a, &chat_id, "before the block").await;

    let (status, _) = h
        .req(
            "PUT",
            &format!("/v1/me/blocks/{}", b.account_id),
            Some(&a.access),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Neither side can post — symmetric in effect, whatever the storage direction.
    for who in [&a, &b] {
        let (status, body) = h.say(who, &chat_id, "after").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"]["code"], "blocked", "{body}");
    }

    // History stays, for both.
    for who in [&a, &b] {
        let (status, body) = h
            .get(&format!("/v1/channels/{chat_id}/posts"), &who.access)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.to_string().contains("before the block"), "{body}");
    }

    // Hidden from the blocker's list, still present in the blocked account's — making it
    // vanish for them would itself be the disclosure §12.5.2 rule 6 forbids.
    let (_, mine) = h.get("/v1/me/chats", &a.access).await;
    assert!(!mine.to_string().contains(&chat_id), "{mine}");
    let (_, theirs) = h.get("/v1/me/chats", &b.access).await;
    assert!(theirs.to_string().contains(&chat_id), "{theirs}");
}

#[tokio::test]
async fn unblocking_restores_posting() {
    let h = harness_or_skip!();
    let a = h.actor("ub-a").await;
    let b = h.actor("ub-b").await;
    let (_, chat) = open_chat(&h, &a, &[&b]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();

    h.req(
        "PUT",
        &format!("/v1/me/blocks/{}", b.account_id),
        Some(&a.access),
        None,
        &[],
    )
    .await;
    assert_eq!(h.say(&b, &chat_id, "x").await.0, StatusCode::FORBIDDEN);

    let (status, _) = h
        .del(&format!("/v1/me/blocks/{}", b.account_id), &a.access)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(h.say(&b, &chat_id, "back").await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn a_blocked_account_cannot_be_told_apart_from_one_that_takes_no_chats() {
    // §12.5.2 rule 6: the same code and the same message, so a block is indistinguishable
    // from a privacy setting — and from an account that does not exist at all.
    let h = harness_or_skip!();
    let a = h.actor("nd-a").await;
    let b = h.actor("nd-b").await;

    h.req(
        "PUT",
        &format!("/v1/me/blocks/{}", a.account_id),
        Some(&b.access),
        None,
        &[],
    )
    .await;

    let (blocked_status, blocked_body) = open_chat(&h, &a, &[&b]).await;
    let (missing_status, missing_body) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [uuid::Uuid::now_v7().to_string()] }),
        )
        .await;

    assert_eq!(
        blocked_status, missing_status,
        "{blocked_body} vs {missing_body}"
    );
    assert_eq!(blocked_body["error"]["code"], missing_body["error"]["code"]);
    assert_eq!(
        blocked_body["error"]["message"],
        missing_body["error"]["message"]
    );
    assert_eq!(blocked_body["error"]["code"], "blocked");
}

#[tokio::test]
async fn a_group_chat_is_not_dissolved_by_a_block() {
    // §12.5.2 rule 3, and a deliberate choice rather than an oversight: enforcing a posting
    // ban inside a group would let one participant silence another for everyone in it.
    let h = harness_or_skip!();
    let a = h.actor("gb-a").await;
    let b = h.actor("gb-b").await;
    let c = h.actor("gb-c").await;

    let (_, chat) = open_chat(&h, &a, &[&b, &c]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();

    h.req(
        "PUT",
        &format!("/v1/me/blocks/{}", b.account_id),
        Some(&a.access),
        None,
        &[],
    )
    .await;

    for who in [&a, &b, &c] {
        let (status, body) = h.say(who, &chat_id, "still talking").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
}

#[tokio::test]
async fn a_block_does_not_reach_a_space_room() {
    // §12.5.2 rules 1 and 7: blocking is a chat-surface control. Hiding room content for one
    // member breaks the conversation for everyone else, so it is moderation's job.
    let h = harness_or_skip!();
    let owner = h.actor("br-o").await;
    let other = h.actor("br-x").await;
    let space = h.space(&owner, "Rooms").await;
    join(&h, &other, &space).await;
    let room = h.room(&owner, &space, "general").await;

    h.req(
        "PUT",
        &format!("/v1/me/blocks/{}", other.account_id),
        Some(&owner.access),
        None,
        &[],
    )
    .await;

    let (status, body) = h.say(&other, &room, "visible to all").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, posts) = h
        .get(&format!("/v1/channels/{room}/posts"), &owner.access)
        .await;
    assert!(
        posts.to_string().contains("visible to all"),
        "a block must not hide room posts: {posts}"
    );
}

#[tokio::test]
async fn blocking_yourself_is_refused_and_blocking_is_idempotent() {
    let h = harness_or_skip!();
    let a = h.actor("bi-a").await;
    let b = h.actor("bi-b").await;

    let (status, _) = h
        .req(
            "PUT",
            &format!("/v1/me/blocks/{}", a.account_id),
            Some(&a.access),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    for _ in 0..2 {
        let (status, _) = h
            .req(
                "PUT",
                &format!("/v1/me/blocks/{}", b.account_id),
                Some(&a.access),
                None,
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (_, list) = h.get("/v1/me/blocks", &a.access).await;
    assert_eq!(list.as_array().expect("array").len(), 1, "{list}");

    // Unblocking twice is equally fine.
    for _ in 0..2 {
        let (status, _) = h
            .del(&format!("/v1/me/blocks/{}", b.account_id), &a.access)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}

// ---------------------------------------------------------------- threads

#[tokio::test]
async fn a_thread_is_visible_to_everyone_who_can_see_its_room() {
    let h = harness_or_skip!();
    let owner = h.actor("th-o").await;
    let member = h.actor("th-m").await;
    let space = h.space(&owner, "Threads").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root message").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (status, thread) = start_thread(&h, &owner, &post_id, "room").await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // A member who has never touched the thread can read and post in it.
    let (status, body) = h
        .get(&format!("/v1/channels/{thread_id}/posts"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h.say(&member, &thread_id, "replying").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // And it appears in the room's thread list without being followed.
    let (status, list) = h
        .get(&format!("/v1/channels/{room}/threads"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.to_string().contains(&thread_id), "{list}");
}

#[tokio::test]
async fn creating_a_thread_on_the_same_post_twice_returns_the_first() {
    let h = harness_or_skip!();
    let owner = h.actor("ti-o").await;
    let space = h.space(&owner, "Idem").await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();

    let (status, first) = start_thread(&h, &owner, &post_id, "room").await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, second) = start_thread(&h, &owner, &post_id, "room").await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(first["id"], second["id"], "one thread per post");
    assert_eq!(second["existing"], true);
}

#[tokio::test]
async fn a_members_thread_is_absent_from_a_non_members_thread_list() {
    // §12.5.1 and §12.6, asserted on the body.
    let h = harness_or_skip!();
    let owner = h.actor("mt-o").await;
    let outsider = h.actor("mt-x").await;
    let space = h.space(&owner, "MembersThread").await;
    join(&h, &outsider, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, open) = start_thread(&h, &owner, &post_id, "room").await;
    let open_id = open["id"].as_str().expect("id").to_owned();

    let (_, post2) = h.say(&owner, &room, "second root").await;
    let post2_id = post2["id"].as_str().expect("id").to_owned();
    let (status, private) = start_thread(&h, &owner, &post2_id, "members").await;
    assert_eq!(status, StatusCode::CREATED, "{private}");
    let private_id = private["id"].as_str().expect("id").to_owned();
    h.say(&owner, &private_id, "secret-grue").await;

    let (status, list) = h
        .get(&format!("/v1/channels/{room}/threads"), &outsider.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    let text = list.to_string();
    assert!(
        text.contains(&open_id),
        "the room-public thread vanished: {text}"
    );
    assert!(
        !text.contains(&private_id),
        "a members-only thread leaked into the list: {text}"
    );

    // Direct fetch, history and posting are all `not_found`, never a denial.
    for route in [
        format!("/v1/channels/{private_id}"),
        format!("/v1/channels/{private_id}/posts"),
    ] {
        let (status, body) = h.get(&route, &outsider.access).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
        assert!(!body.to_string().contains("secret-grue"), "{body}");
    }
    let (status, _) = h.say(&outsider, &private_id, "let me in").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Nor can they follow their way in: self-follow does not reach a 'members' thread.
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{private_id}/membership"),
            Some(&outsider.access),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn being_added_is_the_way_into_a_members_thread() {
    let h = harness_or_skip!();
    let owner = h.actor("ad-o").await;
    let guest = h.actor("ad-g").await;
    let space = h.space(&owner, "AddIn").await;
    join(&h, &guest, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, private) = start_thread(&h, &owner, &post_id, "members").await;
    let private_id = private["id"].as_str().expect("id").to_owned();

    assert_eq!(
        h.get(&format!("/v1/channels/{private_id}/posts"), &guest.access)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let (status, body) = h
        .post(
            &format!("/v1/channels/{private_id}/members/{}", guest.account_id),
            &owner.access,
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    assert_eq!(
        h.get(&format!("/v1/channels/{private_id}/posts"), &guest.access)
            .await
            .0,
        StatusCode::OK
    );

    // Leaving closes it again.
    let (status, _) = h
        .del(
            &format!("/v1/channels/{private_id}/membership"),
            &guest.access,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        h.get(&format!("/v1/channels/{private_id}/posts"), &guest.access)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_thread_dies_with_its_parent_rooms_visibility() {
    // The §12.5.1 criterion: parent access is re-checked at read time, so a stale
    // `channel_member` row cannot keep a thread alive. The member is deliberately left *in*
    // the thread's member list while losing the room.
    let h = harness_or_skip!();
    let owner = h.actor("pv-o").await;
    let member = h.actor("pv-m").await;
    let space = h.space(&owner, "ParentLoss").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "room").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // Posting auto-follows (§12.5.1 path 2), so the member now holds a real membership row
    // without ever having asked for one. Asserted, because the point of this test is that a
    // *stale* row does not grant access — which proves nothing if no row was created.
    let (status, _) = h.say(&member, &thread_id, "I was here").await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, list) = h
        .get(&format!("/v1/channels/{room}/threads"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let entry = list
        .as_array()
        .expect("array")
        .iter()
        .find(|t| t["id"] == thread_id.as_str())
        .expect("the thread is listed");
    assert_eq!(
        entry["following"], true,
        "posting must add the author to the participation list: {entry}"
    );

    // Now take away CH_VIEW on the *room*.
    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("base")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{room}/grants"),
            Some(&owner.access),
            Some(serde_json::json!({
                "subject_kind": "role", "subject_id": base,
                "allow": [], "deny": ["CH_VIEW"],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The thread goes with it, immediately and with no cleanup job.
    for route in [
        format!("/v1/channels/{thread_id}"),
        format!("/v1/channels/{thread_id}/posts"),
    ] {
        let (status, body) = h.get(&route, &member.access).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
        assert!(!body.to_string().contains("I was here"), "{body}");
    }
    assert_eq!(
        h.say(&member, &thread_id, "still here?").await.0,
        StatusCode::NOT_FOUND,
        "a stale channel_member row must not grant access"
    );

    // The owner is unaffected, so the thread genuinely still exists.
    assert_eq!(
        h.get(&format!("/v1/channels/{thread_id}/posts"), &owner.access)
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn posting_in_a_thread_needs_the_thread_capability_not_the_room_one() {
    // §12.5.1: a room can be announcement-only at the top level while discussion continues
    // underneath it, which is the whole reason CH_POST_THREAD is a separate bit.
    let h = harness_or_skip!();
    let owner = h.actor("tc-o").await;
    let member = h.actor("tc-m").await;
    let space = h.space(&owner, "Announce").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "announcements").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "room").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("base")["id"]
        .as_str()
        .expect("id")
        .to_owned();

    // Deny CH_POST on the room, leaving CH_POST_THREAD alone.
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{room}/grants"),
            Some(&owner.access),
            Some(serde_json::json!({
                "subject_kind": "role", "subject_id": base,
                "allow": [], "deny": ["CH_POST"],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    assert_eq!(
        h.say(&member, &room, "top level").await.0,
        StatusCode::FORBIDDEN,
        "the room must be announcement-only"
    );
    let (status, body) = h.say(&member, &thread_id, "but I can reply").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn a_thread_cannot_be_started_from_a_chat_message() {
    // `tr_thread_parent_is_room` enforces it in the database; this is the error a client gets.
    let h = harness_or_skip!();
    let a = h.actor("tk-a").await;
    let b = h.actor("tk-b").await;
    let (_, chat) = open_chat(&h, &a, &[&b]).await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    let (_, post) = h.say(&a, &chat_id, "in a chat").await;
    let post_id = post["id"].as_str().expect("id").to_owned();

    let (status, body) = start_thread(&h, &a, &post_id, "room").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn a_thread_on_a_post_in_an_invisible_room_is_not_found() {
    let h = harness_or_skip!();
    let owner = h.actor("iv-o").await;
    let outsider = h.actor("iv-x").await;
    let space = h.space(&owner, "Invisible").await;
    join(&h, &outsider, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();

    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("base")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    h.req(
        "PUT",
        &format!("/v1/channels/{room}/grants"),
        Some(&owner.access),
        Some(serde_json::json!({
            "subject_kind": "role", "subject_id": base,
            "allow": [], "deny": ["CH_VIEW"],
        })),
        &[],
    )
    .await;

    let (status, body) = start_thread(&h, &outsider, &post_id, "room").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

// ------------------------------------------- §12.5.1 path 3: mention-based addition

/// Whether `who` is following `thread_id`, read from the thread list of its parent room.
async fn is_following(
    h: &common::Harness,
    who: &Actor,
    room: &str,
    thread_id: &str,
) -> Option<bool> {
    let (status, list) = h
        .get(&format!("/v1/channels/{room}/threads"), &who.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list.as_array()
        .expect("array")
        .iter()
        .find(|t| t["id"] == thread_id)
        .map(|t| t["following"] == true)
}

#[tokio::test]
async fn being_mentioned_in_a_thread_adds_you_to_it() {
    // §12.5.1 membership path 3. Implemented after Phase 6 supplied the mention extraction
    // it was waiting on; Phase 6 delivered the extraction and never wired this up.
    let h = harness_or_skip!();
    let owner = h.actor("mt-o").await;
    let named = h.actor("mt-n").await;
    let bystander = h.actor("mt-b").await;
    let space = h.space(&owner, "Mention Threads").await;
    join(&h, &named, &space).await;
    join(&h, &bystander, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "room").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // Neither is following yet.
    assert_eq!(
        is_following(&h, &named, &room, &thread_id).await,
        Some(false)
    );
    assert_eq!(
        is_following(&h, &bystander, &room, &thread_id).await,
        Some(false)
    );

    let (status, _) = h
        .say(
            &owner,
            &thread_id,
            &format!("@[{}] have a look", named.account_id),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    assert_eq!(
        is_following(&h, &named, &room, &thread_id).await,
        Some(true),
        "a mentioned account was not added to the thread"
    );
    // And only the person named: a mention is not an invitation to the whole room.
    assert_eq!(
        is_following(&h, &bystander, &room, &thread_id).await,
        Some(false),
        "someone who was not mentioned was added"
    );
}

#[tokio::test]
async fn a_mention_cannot_admit_anyone_to_a_members_thread() {
    // The case that decides the whole design. §12.5.1 makes explicit addition "the only
    // inbound path besides creation" for a `'members'` thread, because there
    // `channel_member` *is* the access list — so if a mention added someone, anyone who
    // could post in the parent room could admit themselves to a private thread by naming
    // themselves in it.
    let h = harness_or_skip!();
    let owner = h.actor("mx-o").await;
    let outsider = h.actor("mx-x").await;
    let space = h.space(&owner, "Private Threads").await;
    join(&h, &outsider, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "members").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // The owner names the outsider inside the private thread.
    let (status, _) = h
        .say(
            &owner,
            &thread_id,
            &format!("@[{}] come in", outsider.account_id),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // The thread is still invisible to them: not in the list, and not readable.
    assert_eq!(
        is_following(&h, &outsider, &room, &thread_id).await,
        None,
        "a 'members' thread became visible to someone who was merely mentioned"
    );
    let (status, body) = h
        .get(&format!("/v1/channels/{thread_id}/posts"), &outsider.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.to_string().contains("come in"), "{body}");
}

#[tokio::test]
async fn a_mention_does_not_add_someone_who_cannot_view_the_parent_room() {
    // The spec's own condition on path 3 is "if it can view the thread", and for a thread
    // that resolves through the parent room.
    let h = harness_or_skip!();
    let owner = h.actor("mv2-o").await;
    let blind = h.actor("mv2-b").await;
    let space = h.space(&owner, "Hidden Parent").await;
    join(&h, &blind, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "room").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // Deny CH_VIEW on the parent room for the base role.
    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("roles")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("base role")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{room}/grants"),
            Some(&owner.access),
            Some(serde_json::json!({
                "subject_kind": "role", "subject_id": base,
                "allow": [], "deny": ["CH_VIEW"],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _) = h
        .say(
            &owner,
            &thread_id,
            &format!("@[{}] you cannot see this", blind.account_id),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // They cannot see the room, so they cannot see the thread list at all — and no
    // membership row was created on their behalf.
    let (status, _) = h
        .get(&format!("/v1/channels/{thread_id}/posts"), &blind.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        !h.is_channel_member(&thread_id, &blind.account_id).await,
        "a mention added someone who cannot view the parent room"
    );
}

#[tokio::test]
async fn a_broadcast_or_role_mention_does_not_add_the_whole_space_to_a_thread() {
    // Path 3 is "@-mentioned", meaning named directly. `@all` resolving to a membership
    // insert would turn one post into an unbounded write against the participation list.
    let h = harness_or_skip!();
    let owner = h.actor("mz-o").await;
    let member = h.actor("mz-m").await;
    let space = h.space(&owner, "Broadcast Threads").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, post) = h.say(&owner, &room, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();
    let (_, thread) = start_thread(&h, &owner, &post_id, "room").await;
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    let (status, _) = h.say(&owner, &thread_id, "@all gather round").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        is_following(&h, &member, &room, &thread_id).await,
        Some(false),
        "@all added a non-participant to the thread"
    );

    // A reply ping is likewise not a mention for this purpose.
    let (_, root_reply) = h.say(&member, &room, "something to quote").await;
    let quoted = root_reply["id"].as_str().expect("id").to_owned();
    let (status, body) = h
        .req(
            "POST",
            &format!("/v1/channels/{thread_id}/posts"),
            Some(&owner.access),
            Some(serde_json::json!({ "body": "quoting you", "reply_to_id": quoted })),
            &[("idempotency-key", &uuid::Uuid::new_v4().to_string())],
        )
        .await;
    // The quoted post is in the room, not the thread, so it pings nobody (§12.6 rule 5);
    // either way the member must not have been added by it.
    assert!(
        status == StatusCode::CREATED || status == StatusCode::UNPROCESSABLE_ENTITY,
        "{body}"
    );
    assert_eq!(
        is_following(&h, &member, &room, &thread_id).await,
        Some(false),
        "a reply ping added someone to the thread"
    );
}
