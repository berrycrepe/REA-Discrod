//! Phase 7: search. RECON_SPEC.md §15 Phase 7, §12.6 rule 3.
//!
//! The adversarial fixture the done-criteria ask for is `hidden_everywhere`: one account with
//! a needle planted in **every** kind of place it must not be found — a room denied `CH_VIEW`,
//! a `'members'` thread it is not in, a chat between two other people, and a space it does not
//! belong to — alongside one place it must be found, so an empty result set cannot pass by
//! accident.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::Actor;

/// A token nothing else in the corpus contains, so a hit is unambiguous.
const NEEDLE: &str = "xyzzyplugh";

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

async fn find(h: &common::Harness, who: &Actor, q: &str) -> serde_json::Value {
    let (status, body) = h.get(&format!("/v1/search?q={q}"), &who.access).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn hit_channels(body: &serde_json::Value) -> Vec<String> {
    body["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|h| h["channel_id"].as_str().expect("channel_id").to_owned())
        .collect()
}

// ---------------------------------------------------------------- the adversarial fixture

#[tokio::test]
async fn search_never_returns_a_post_from_a_channel_the_actor_cannot_view() {
    // The Phase 7 headline criterion, against a fixture built to break it four ways.
    let h = harness_or_skip!();
    let owner = h.actor("sv-o").await;
    let seeker = h.actor("sv-s").await;
    let stranger = h.actor("sv-x").await;

    let space = h.space(&owner, "Adversarial").await;
    join(&h, &seeker, &space).await;
    join(&h, &stranger, &space).await;

    // 1. A room the seeker can see. The needle MUST be found here.
    let open = h.room(&owner, &space, "open").await;
    h.say(&owner, &open, &format!("findable {NEEDLE} here"))
        .await;

    // 2. A room denied CH_VIEW.
    let hidden = h.room(&owner, &space, "hidden").await;
    h.say(&owner, &hidden, &format!("denied {NEEDLE} room"))
        .await;
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &hidden, &base, &["CH_VIEW"]).await;

    // 3. A 'members' thread the seeker is not in.
    let (_, root) = h.say(&owner, &open, "thread root").await;
    let root_id = root["id"].as_str().expect("id");
    let (status, thread) = h
        .post(
            &format!("/v1/posts/{root_id}/thread"),
            &owner.access,
            serde_json::json!({ "access": "members" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    let private_thread = thread["id"].as_str().expect("id").to_owned();
    h.say(&owner, &private_thread, &format!("private {NEEDLE} thread"))
        .await;

    // 4. A chat between two other people.
    let (_, chat) = h
        .post(
            "/v1/chats",
            &owner.access,
            serde_json::json!({ "participant_ids": [stranger.account_id] }),
        )
        .await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    h.say(&owner, &chat_id, &format!("chat {NEEDLE} secret"))
        .await;

    // 5. A whole space the seeker never joined.
    let other_space = h.space(&owner, "Elsewhere Entirely").await;
    let other_room = h.room(&owner, &other_space, "general").await;
    h.say(&owner, &other_room, &format!("offsite {NEEDLE} post"))
        .await;

    let body = find(&h, &seeker, NEEDLE).await;
    let channels = hit_channels(&body);

    // The positive control: an empty result set must not pass this test.
    assert!(
        channels.contains(&open),
        "the visible post was not found at all, so the negatives prove nothing: {body}"
    );

    for (label, forbidden) in [
        ("a room denied CH_VIEW", &hidden),
        ("a members-only thread", &private_thread),
        ("someone else's chat", &chat_id),
        ("a space the actor never joined", &other_room),
    ] {
        assert!(
            !channels.contains(forbidden),
            "search leaked {label}: {body}"
        );
    }

    // And the bodies themselves never appear, whatever channel is reported.
    let text = body.to_string();
    for leaked in ["denied", "private", "secret", "offsite"] {
        assert!(!text.contains(leaked), "a body leaked ({leaked}): {text}");
    }

    // The owner, who can see all of it, finds all of it — so the fixture really does contain
    // five matches and the seeker's single hit is a restriction, not an indexing failure.
    let owner_hits = find(&h, &owner, NEEDLE).await;
    assert_eq!(
        owner_hits["hits"].as_array().expect("hits").len(),
        5,
        "the fixture should hold five matches for the owner: {owner_hits}"
    );
}

#[tokio::test]
async fn losing_access_removes_results_that_were_visible_a_moment_ago() {
    let h = harness_or_skip!();
    let owner = h.actor("sl-o").await;
    let member = h.actor("sl-m").await;
    let space = h.space(&owner, "Revoked Search").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, &format!("{NEEDLE} before revocation"))
        .await;

    assert!(hit_channels(&find(&h, &member, NEEDLE).await).contains(&room));

    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_VIEW"]).await;

    let body = find(&h, &member, NEEDLE).await;
    assert!(body["hits"].as_array().expect("hits").is_empty(), "{body}");
    assert!(!body.to_string().contains("revocation"), "{body}");
}

#[tokio::test]
async fn a_deleted_post_leaves_the_results_immediately() {
    // The second Phase 7 criterion. A deleted post is a tombstone, not an absent row, so this
    // is about the predicate rather than about cleanup.
    let h = harness_or_skip!();
    let owner = h.actor("sd-o").await;
    let space = h.space(&owner, "Deletions").await;
    let room = h.room(&owner, &space, "general").await;
    let (_, post) = h.say(&owner, &room, &format!("{NEEDLE} doomed")).await;
    let pid = post["id"].as_str().expect("id").to_owned();

    assert_eq!(
        find(&h, &owner, NEEDLE).await["hits"]
            .as_array()
            .expect("hits")
            .len(),
        1
    );

    let (status, _) = h.del(&format!("/v1/posts/{pid}"), &owner.access).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let body = find(&h, &owner, NEEDLE).await;
    assert!(body["hits"].as_array().expect("hits").is_empty(), "{body}");
    assert!(!body.to_string().contains("doomed"), "{body}");
}

#[tokio::test]
async fn the_channel_count_is_the_actors_own_surface_and_not_a_probe() {
    // `channels_searched` reports how many channels the query covered. It must count what the
    // actor can reach and nothing else, or it becomes exactly the oracle §12.6 rule 3 forbids.
    let h = harness_or_skip!();
    let owner = h.actor("cc-o").await;
    let member = h.actor("cc-m").await;
    let space = h.space(&owner, "Counting").await;
    join(&h, &member, &space).await;
    let visible = h.room(&owner, &space, "visible").await;
    let hidden = h.room(&owner, &space, "hidden").await;
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &hidden, &base, &["CH_VIEW"]).await;

    let before = find(&h, &member, NEEDLE).await["channels_searched"]
        .as_u64()
        .expect("count");
    // Exactly the one visible room: the hidden one must not be counted even though the
    // member is a member of the space that contains it.
    assert_eq!(
        before, 1,
        "expected only {visible} to be counted, not {hidden}"
    );

    // Adding a room the member cannot see must not change their count.
    let hidden2 = h.room(&owner, &space, "hidden-two").await;
    deny(&h, &owner, &hidden2, &base, &["CH_VIEW"]).await;
    let after = find(&h, &member, NEEDLE).await["channels_searched"]
        .as_u64()
        .expect("count");
    assert_eq!(before, after, "an invisible room changed the count");

    // Adding one they can see does.
    h.room(&owner, &space, "visible-two").await;
    let grown = find(&h, &member, NEEDLE).await["channels_searched"]
        .as_u64()
        .expect("count");
    assert_eq!(grown, after + 1, "a visible room did not change the count");
}

// ---------------------------------------------------------------- behaviour

#[tokio::test]
async fn search_finds_words_in_any_order_and_supports_quoted_phrases() {
    let h = harness_or_skip!();
    let owner = h.actor("sw-o").await;
    let space = h.space(&owner, "Phrases").await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, "the quick brown fox jumps").await;
    h.say(&owner, &room, "brown bread and quick bread").await;

    // Both posts contain "quick" and "brown".
    let both = find(&h, &owner, "quick%20brown").await;
    assert_eq!(both["hits"].as_array().expect("hits").len(), 2, "{both}");

    // Only the first has them adjacent.
    let phrase = find(&h, &owner, "%22quick%20brown%22").await;
    assert_eq!(
        phrase["hits"].as_array().expect("hits").len(),
        1,
        "{phrase}"
    );
    assert!(
        phrase["hits"][0]["body"]
            .as_str()
            .expect("body")
            .contains("fox"),
        "{phrase}"
    );
}

#[tokio::test]
async fn search_does_not_stem() {
    // A consequence of the spec's `simple` text search configuration, asserted rather than
    // left to be discovered: "run" does not match "running". Uniformly literal is easier to
    // explain than correct in English and odd in every other language.
    let h = harness_or_skip!();
    let owner = h.actor("ss-o").await;
    let space = h.space(&owner, "Stemming").await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, "I am running late").await;

    assert!(
        find(&h, &owner, "running").await["hits"]
            .as_array()
            .expect("hits")
            .len()
            == 1
    );
    assert!(
        find(&h, &owner, "run").await["hits"]
            .as_array()
            .expect("hits")
            .is_empty(),
        "simple config should not stem"
    );
}

#[tokio::test]
async fn an_excerpt_marks_the_match_and_the_body_is_returned_whole() {
    let h = harness_or_skip!();
    let owner = h.actor("se-o").await;
    let space = h.space(&owner, "Excerpts").await;
    let room = h.room(&owner, &space, "general").await;
    h.say(
        &owner,
        &room,
        &format!("a long message mentioning {NEEDLE} somewhere inside it"),
    )
    .await;

    let body = find(&h, &owner, NEEDLE).await;
    let hit = &body["hits"][0];
    let excerpt = hit["excerpt"].as_str().expect("excerpt");
    assert!(
        excerpt.contains(&format!("<mark>{NEEDLE}</mark>")),
        "{excerpt}"
    );
    assert!(
        hit["body"]
            .as_str()
            .expect("body")
            .contains("somewhere inside it"),
        "{hit}"
    );
    // `seq` is present so a client can jump to context.
    assert!(hit["seq"].as_i64().expect("seq") > 0, "{hit}");
}

#[tokio::test]
async fn filters_narrow_the_search() {
    let h = harness_or_skip!();
    let owner = h.actor("sf-o").await;
    let other = h.actor("sf-t").await;
    let space = h.space(&owner, "Filters").await;
    join(&h, &other, &space).await;
    let room_a = h.room(&owner, &space, "room-a").await;
    let room_b = h.room(&owner, &space, "room-b").await;

    h.say(&owner, &room_a, &format!("{NEEDLE} by owner in a"))
        .await;
    h.say(&other, &room_b, &format!("{NEEDLE} by other in b"))
        .await;
    h.say(
        &owner,
        &room_b,
        &format!("{NEEDLE} see https://example.test/x"),
    )
    .await;

    // By channel.
    let (_, body) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&channel_id={room_a}"),
            &owner.access,
        )
        .await;
    assert_eq!(body["hits"].as_array().expect("hits").len(), 1, "{body}");
    assert_eq!(body["channels_searched"], 1, "{body}");

    // By author.
    let (_, body) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&author_id={}", other.account_id),
            &owner.access,
        )
        .await;
    assert_eq!(body["hits"].as_array().expect("hits").len(), 1, "{body}");
    assert!(
        body["hits"][0]["body"]
            .as_str()
            .expect("body")
            .contains("by other"),
        "{body}"
    );

    // By content predicate.
    let (_, body) = h
        .get(&format!("/v1/search?q={NEEDLE}&has=link"), &owner.access)
        .await;
    assert_eq!(body["hits"].as_array().expect("hits").len(), 1, "{body}");
    assert!(
        body["hits"][0]["body"]
            .as_str()
            .expect("body")
            .contains("https://"),
        "{body}"
    );

    // By space.
    let (_, body) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&space_id={space}"),
            &owner.access,
        )
        .await;
    assert_eq!(body["hits"].as_array().expect("hits").len(), 3, "{body}");
}

#[tokio::test]
async fn a_channel_filter_cannot_be_used_to_probe_for_a_channel() {
    // Scoping narrows; it never widens, and it never errors in a way that confirms existence.
    let h = harness_or_skip!();
    let owner = h.actor("sp-o").await;
    let outsider = h.actor("sp-x").await;
    let space = h.space(&owner, "Probing").await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, &format!("{NEEDLE} inside")).await;

    // A real channel the outsider cannot see, and an id that never existed, answer alike.
    let (real_status, real) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&channel_id={room}"),
            &outsider.access,
        )
        .await;
    let (fake_status, fake) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&channel_id={}", uuid::Uuid::now_v7()),
            &outsider.access,
        )
        .await;
    assert_eq!(real_status, fake_status);
    assert_eq!(real["hits"], fake["hits"]);
    assert_eq!(
        real["channels_searched"], fake["channels_searched"],
        "{real} vs {fake}"
    );
    assert_eq!(real["channels_searched"], 0);

    // Likewise for a space.
    let (s1, b1) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&space_id={space}"),
            &outsider.access,
        )
        .await;
    let (s2, b2) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&space_id={}", uuid::Uuid::now_v7()),
            &outsider.access,
        )
        .await;
    assert_eq!(s1, s2);
    assert_eq!(
        b1["channels_searched"], b2["channels_searched"],
        "{b1} vs {b2}"
    );
}

#[tokio::test]
async fn pagination_walks_the_whole_result_set_without_repeating() {
    let h = harness_or_skip!();
    let owner = h.actor("sg-o").await;
    let space = h.space(&owner, "Paging").await;
    let room = h.room(&owner, &space, "general").await;
    for i in 0..7 {
        h.say(&owner, &room, &format!("{NEEDLE} item {i}")).await;
    }

    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let path = match &cursor {
            Some(c) => format!("/v1/search?q={NEEDLE}&limit=3&cursor={c}"),
            None => format!("/v1/search?q={NEEDLE}&limit=3"),
        };
        let (status, body) = h.get(&path, &owner.access).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for hit in body["hits"].as_array().expect("hits") {
            seen.push(hit["post_id"].as_str().expect("id").to_owned());
        }
        match body["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }

    assert_eq!(seen.len(), 7, "walked {} posts, expected 7", seen.len());
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 7, "a post was returned twice: {seen:?}");
}

#[tokio::test]
async fn a_query_is_validated_and_a_cursor_is_not_guessed_at() {
    let h = harness_or_skip!();
    let owner = h.actor("sq-o").await;

    for q in ["", "a", "%20%20"] {
        let (status, body) = h.get(&format!("/v1/search?q={q}"), &owner.access).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "accepted {q:?}: {body}"
        );
        assert_eq!(body["error"]["detail"]["field"], "q", "{body}");
    }

    let (status, body) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&cursor=notacursor"),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "cursor", "{body}");

    for (param, value) in [
        ("has", "video"),
        ("before", "yesterday"),
        ("space_id", "nope"),
    ] {
        let (status, body) = h
            .get(
                &format!("/v1/search?q={NEEDLE}&{param}={value}"),
                &owner.access,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{param}: {body}");
        assert_eq!(body["error"]["detail"]["field"], param, "{body}");
    }
}

#[tokio::test]
async fn a_search_term_that_looks_like_tsquery_syntax_is_harmless() {
    // `websearch_to_tsquery` is total: unlike `to_tsquery` it never raises on malformed input,
    // and the text is a bound parameter rather than interpolated SQL. Asserted so a later
    // change to `to_tsquery` for operator support cannot pass quietly.
    let h = harness_or_skip!();
    let owner = h.actor("st-o").await;
    let space = h.space(&owner, "Syntax").await;
    let room = h.room(&owner, &space, "general").await;
    h.say(&owner, &room, &format!("{NEEDLE} ordinary text"))
        .await;

    for q in [
        "%26%26",
        "%7C%7C%21",
        "%3A%2A",
        "%27%3B%20DROP%20TABLE%20post%3B%20--",
        "%28%28%28",
    ] {
        let (status, body) = h.get(&format!("/v1/search?q={q}"), &owner.access).await;
        assert_eq!(status, StatusCode::OK, "query {q:?} errored: {body}");
    }

    // The table is still there.
    let (status, body) = h
        .get(&format!("/v1/search?q={NEEDLE}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hits"].as_array().expect("hits").len(), 1, "{body}");
}

#[tokio::test]
async fn a_chat_is_searchable_by_its_participants_only() {
    let h = harness_or_skip!();
    let a = h.actor("sc-a").await;
    let b = h.actor("sc-b").await;
    let (_, chat) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [b.account_id] }),
        )
        .await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();
    h.say(&a, &chat_id, &format!("{NEEDLE} between us")).await;

    for who in [&a, &b] {
        let channels = hit_channels(&find(&h, who, NEEDLE).await);
        assert!(
            channels.contains(&chat_id),
            "a participant could not find their own chat"
        );
    }

    // A space filter excludes chats entirely, because a chat belongs to no space.
    let space = h.space(&a, "No Chats Here").await;
    let (_, body) = h
        .get(
            &format!("/v1/search?q={NEEDLE}&space_id={space}"),
            &a.access,
        )
        .await;
    assert!(body["hits"].as_array().expect("hits").is_empty(), "{body}");
}

#[tokio::test]
async fn a_room_public_thread_is_searchable_without_joining_it() {
    // The positive half of the thread rule. `searchable_channels` resolves threads from their
    // parent room's grants with `ChannelShape::Thread`, and a bug there would most likely
    // make *every* thread invisible — which the adversarial test would pass happily, since it
    // only asserts that a `'members'` thread is absent.
    let h = harness_or_skip!();
    let owner = h.actor("srt-o").await;
    let member = h.actor("srt-m").await;
    let space = h.space(&owner, "Public Threads").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;
    let (_, root) = h.say(&owner, &room, "thread root").await;
    let root_id = root["id"].as_str().expect("id");

    let (status, thread) = h
        .post(
            &format!("/v1/posts/{root_id}/thread"),
            &owner.access,
            serde_json::json!({ "access": "room" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    let thread_id = thread["id"].as_str().expect("id").to_owned();
    h.say(&owner, &thread_id, &format!("{NEEDLE} in a public thread"))
        .await;

    // The member has never touched the thread.
    let channels = hit_channels(&find(&h, &member, NEEDLE).await);
    assert!(
        channels.contains(&thread_id),
        "a room-public thread was not searchable by a room member: {channels:?}"
    );

    // And it goes away with the parent room, in search as everywhere else.
    let base = base_role(&h, &owner, &space).await;
    deny(&h, &owner, &room, &base, &["CH_VIEW"]).await;
    let body = find(&h, &member, NEEDLE).await;
    assert!(
        body["hits"].as_array().expect("hits").is_empty(),
        "a thread outlived its parent room's visibility in search: {body}"
    );
}
