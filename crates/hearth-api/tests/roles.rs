//! Phase 4: roles, ranks, grants and non-disclosure. RECON_SPEC.md §12.3, §12.4, §12.6.
//!
//! The §12.6 tests assert on **response bodies**, not status codes. A hidden room that
//! returns 200 with its name in a list is still disclosed, and a status-code assertion would
//! pass. That is the class of bug this file exists to catch.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::Actor;

/// Creates a role with capabilities and returns its id.
async fn role(
    h: &common::Harness,
    owner: &Actor,
    space: &str,
    name: &str,
    caps: &[&str],
) -> String {
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/roles"),
            &owner.access,
            serde_json::json!({ "name": name, "caps": caps }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().expect("id").to_owned()
}

async fn give(h: &common::Harness, owner: &Actor, space: &str, who: &Actor, roles: &[&str]) {
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/spaces/{space}/members/{}/roles", who.account_id),
            Some(&owner.access),
            Some(serde_json::json!({ "roles": roles })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn grant(
    h: &common::Harness,
    owner: &Actor,
    channel: &str,
    kind: &str,
    subject: &str,
    allow: &[&str],
    deny: &[&str],
) -> (StatusCode, serde_json::Value) {
    h.req(
        "PUT",
        &format!("/v1/channels/{channel}/grants"),
        Some(&owner.access),
        Some(serde_json::json!({
            "subject_kind": kind,
            "subject_id": subject,
            "allow": allow,
            "deny": deny,
        })),
        &[],
    )
    .await
}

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

// ---------------------------------------------------------------- roles

#[tokio::test]
async fn a_role_grants_capabilities_its_holders_did_not_have() {
    let h = harness_or_skip!();
    let owner = h.actor("ro").await;
    let member = h.actor("rm").await;
    let space = h.space(&owner, "Roles").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    // A plain member cannot edit rooms.
    let (status, _) = h
        .patch(
            &format!("/v1/channels/{room}"),
            &member.access,
            serde_json::json!({ "topic": "nope" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let editor = role(&h, &owner, &space, "Editor", &["ROOM_MANAGE"]).await;
    give(&h, &owner, &space, &member, &[&editor]).await;

    let (status, body) = h
        .patch(
            &format!("/v1/channels/{room}"),
            &member.access,
            serde_json::json!({ "topic": "now I can" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_role_cannot_be_given_capabilities_the_editor_lacks() {
    let h = harness_or_skip!();
    let owner = h.actor("eo").await;
    let manager = h.actor("em").await;
    let space = h.space(&owner, "Escalation").await;
    join(&h, &manager, &space).await;

    // The manager may administer roles but holds nothing else.
    let mgr_role = role(&h, &owner, &space, "Manager", &["ROLE_MANAGE"]).await;
    give(&h, &owner, &space, &manager, &[&mgr_role]).await;

    // A role they *can* grant works, so the refusal below is about the capability and not
    // about role creation being closed to managers at all.
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/roles"),
            &manager.access,
            serde_json::json!({ "name": "Fine", "caps": [] }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a manager must be able to create roles: {body}"
    );

    // They cannot mint a role carrying a capability they do not have.
    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/roles"),
            &manager.access,
            serde_json::json!({ "name": "Sneaky", "caps": ["SPACE_ADMIN"] }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "rank_too_low");
    assert_eq!(body["error"]["detail"]["escalates"], "SPACE_ADMIN");
}

#[tokio::test]
async fn a_manager_cannot_touch_a_role_at_or_above_their_own_rank() {
    let h = harness_or_skip!();
    let owner = h.actor("ho").await;
    let manager = h.actor("hm").await;
    let space = h.space(&owner, "Hierarchy").await;
    join(&h, &manager, &space).await;

    // Roles are created at the *bottom*, so the one created first ends up higher: creating
    // Manager afterwards pushes Higher up a rank.
    let higher = role(&h, &owner, &space, "Higher", &[]).await;
    let mgr_role = role(&h, &owner, &space, "Manager", &["ROLE_MANAGE"]).await;
    give(&h, &owner, &space, &manager, &[&mgr_role]).await;

    let (status, body) = h
        .patch(
            &format!("/v1/spaces/{space}/roles/{higher}"),
            &manager.access,
            serde_json::json!({ "name": "Renamed" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["blocked_by"], "role");

    // And their own role is equally untouchable: equal rank is not authority.
    let (status, _) = h
        .patch(
            &format!("/v1/spaces/{space}/roles/{mgr_role}"),
            &manager.access,
            serde_json::json!({ "name": "Promoted" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn reordering_rewrites_every_rank_in_one_transaction() {
    let h = harness_or_skip!();
    let owner = h.actor("oo").await;
    let space = h.space(&owner, "Order").await;
    let a = role(&h, &owner, &space, "Alpha", &[]).await;
    let b = role(&h, &owner, &space, "Bravo", &[]).await;
    let c = role(&h, &owner, &space, "Charlie", &[]).await;

    // Reversing the order is the case a per-role loop cannot do: every rank collides with a
    // rank another role has not vacated yet.
    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/spaces/{space}/roles/order"),
            Some(&owner.access),
            Some(serde_json::json!({ "order": [c, b, a] })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let names: Vec<&str> = body
        .as_array()
        .expect("array")
        .iter()
        .map(|r| r["name"].as_str().expect("name"))
        .collect();
    // Listed highest first, and the base role is at the bottom.
    assert_eq!(
        names,
        vec!["Alpha", "Bravo", "Charlie", "everyone"],
        "{body}"
    );
}

#[tokio::test]
async fn a_partial_order_is_refused_outright() {
    let h = harness_or_skip!();
    let owner = h.actor("po").await;
    let space = h.space(&owner, "Partial").await;
    let a = role(&h, &owner, &space, "Alpha", &[]).await;
    let _b = role(&h, &owner, &space, "Bravo", &[]).await;

    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/spaces/{space}/roles/order"),
            Some(&owner.access),
            Some(serde_json::json!({ "order": [a] })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["field"], "order");
}

#[tokio::test]
async fn the_base_role_cannot_be_deleted_or_assigned() {
    let h = harness_or_skip!();
    let owner = h.actor("bo").await;
    let member = h.actor("bm").await;
    let space = h.space(&owner, "Base").await;
    join(&h, &member, &space).await;

    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["is_base"] == true)
        .expect("a base role exists");
    let base_id = base["id"].as_str().expect("id");

    let (status, _) = h
        .del(
            &format!("/v1/spaces/{space}/roles/{base_id}"),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/spaces/{space}/members/{}/roles", member.account_id),
            Some(&owner.access),
            Some(serde_json::json!({ "roles": [base_id] })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

// ---------------------------------------------------------------- grants

#[tokio::test]
async fn a_channel_deny_silences_a_member_who_can_post_elsewhere() {
    // The Phase 4 done-criterion, restated for the documented semantics: CH_POST comes from
    // the space base role, a Muted role denies it on one room, and the deny wins because the
    // space tier is allow-only.
    let h = harness_or_skip!();
    let owner = h.actor("mo").await;
    let member = h.actor("mm").await;
    let space = h.space(&owner, "Muting").await;
    join(&h, &member, &space).await;
    let loud = h.room(&owner, &space, "loud").await;
    let quiet = h.room(&owner, &space, "quiet").await;

    let muted = role(&h, &owner, &space, "Muted", &[]).await;
    give(&h, &owner, &space, &member, &[&muted]).await;
    let (status, body) = grant(&h, &owner, &quiet, "role", &muted, &[], &["CH_POST"]).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _) = h.say(&member, &loud, "still talking").await;
    assert_eq!(status, StatusCode::CREATED, "the other room is unaffected");

    let (status, body) = h.say(&member, &quiet, "should fail").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "cap_denied");

    // Reading is untouched: a mute must not blind.
    let (status, _) = h
        .get(&format!("/v1/channels/{quiet}/posts"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_role_allow_defeats_a_role_deny_in_the_same_channel() {
    // The documented behaviour Divergence 2 used to invert, asserted end-to-end so the
    // reversal is visible in the product and not only in a unit test.
    let h = harness_or_skip!();
    let owner = h.actor("ao").await;
    let member = h.actor("am").await;
    let space = h.space(&owner, "AllowWins").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "contested").await;

    let muted = role(&h, &owner, &space, "Muted", &[]).await;
    let speaker = role(&h, &owner, &space, "Speaker", &[]).await;
    give(&h, &owner, &space, &member, &[&muted, &speaker]).await;

    grant(&h, &owner, &room, "role", &muted, &[], &["CH_POST"]).await;
    let (status, _) = grant(&h, &owner, &room, "role", &speaker, &["CH_POST"], &[]).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h.say(&member, &room, "allow wins").await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a role-tier allow must beat a role-tier deny: {body}"
    );

    // And the member tier is the escape hatch that still works.
    grant(
        &h,
        &owner,
        &room,
        "account",
        &member.account_id,
        &[],
        &["CH_POST"],
    )
    .await;
    let (status, _) = h.say(&member, &room, "now silenced").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a member deny beats every role"
    );
}

#[tokio::test]
async fn a_shelf_grant_is_inherited_by_its_rooms_and_overridden_by_them() {
    let h = harness_or_skip!();
    let owner = h.actor("so").await;
    let member = h.actor("sm").await;
    let space = h.space(&owner, "Shelves").await;
    join(&h, &member, &space).await;

    let (status, shelf) = h
        .post(
            &format!("/v1/spaces/{space}/shelves"),
            &owner.access,
            serde_json::json!({ "name": "Staff" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{shelf}");
    let shelf_id = shelf["id"].as_str().expect("id").to_owned();

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/rooms"),
            &owner.access,
            serde_json::json!({ "name": "inherits", "shelf_id": shelf_id }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let inherits = body["id"].as_str().expect("id").to_owned();

    let (status, body) = h
        .post(
            &format!("/v1/spaces/{space}/rooms"),
            &owner.access,
            serde_json::json!({ "name": "overrides", "shelf_id": shelf_id }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let overrides = body["id"].as_str().expect("id").to_owned();

    let muted = role(&h, &owner, &space, "Hushed", &[]).await;
    give(&h, &owner, &space, &member, &[&muted]).await;

    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/shelves/{shelf_id}/grants"),
            Some(&owner.access),
            Some(serde_json::json!({
                "subject_kind": "role", "subject_id": muted,
                "allow": [], "deny": ["CH_POST"],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Configure once on the shelf; both rooms inherit.
    let (status, _) = h.say(&member, &inherits, "blocked by the shelf").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = h.say(&member, &overrides, "also blocked").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The room has the last word.
    grant(&h, &owner, &overrides, "role", &muted, &["CH_POST"], &[]).await;
    let (status, body) = h.say(&member, &overrides, "re-granted by the room").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = h.say(&member, &inherits, "still blocked").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the other room is unaffected"
    );
}

#[tokio::test]
async fn a_grant_cannot_allow_what_its_author_does_not_hold() {
    let h = harness_or_skip!();
    let owner = h.actor("go").await;
    let gm = h.actor("gg").await;
    let space = h.space(&owner, "GrantEscalation").await;
    join(&h, &gm, &space).await;
    let room = h.room(&owner, &space, "room").await;

    let gm_role = role(&h, &owner, &space, "Granter", &["GRANT_MANAGE"]).await;
    give(&h, &owner, &space, &gm, &[&gm_role]).await;
    // Deny the granter the ability to pin, then have them try to grant it to themselves.
    grant(&h, &owner, &room, "role", &gm_role, &[], &["CH_PIN"]).await;

    let (status, body) = h
        .req(
            "PUT",
            &format!("/v1/channels/{room}/grants"),
            Some(&gm.access),
            Some(serde_json::json!({
                "subject_kind": "account", "subject_id": gm.account_id,
                "allow": ["CH_PIN"], "deny": [],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["escalates"], "CH_PIN");
}

#[tokio::test]
async fn a_grant_is_rejected_when_it_is_self_contradictory_or_out_of_scope() {
    let h = harness_or_skip!();
    let owner = h.actor("vo").await;
    let space = h.space(&owner, "GrantValidation").await;
    let room = h.room(&owner, &space, "room").await;
    let r = role(&h, &owner, &space, "Some", &[]).await;

    let (status, body) = grant(&h, &owner, &room, "role", &r, &["CH_POST"], &["CH_POST"]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // A space capability has no per-channel meaning.
    let (status, body) = grant(&h, &owner, &room, "role", &r, &["SPACE_EDIT"], &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["not_channel_scoped"], "SPACE_EDIT");

    // An unknown capability name is an error, never a silent zero.
    let (status, body) = grant(&h, &owner, &room, "role", &r, &["CH_TELEPORT"], &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["detail"]["unknown"], "CH_TELEPORT");
}

#[tokio::test]
async fn clearing_a_grant_removes_the_row_rather_than_storing_a_no_op() {
    let h = harness_or_skip!();
    let owner = h.actor("co").await;
    let space = h.space(&owner, "Clearing").await;
    let room = h.room(&owner, &space, "room").await;
    let r = role(&h, &owner, &space, "Some", &[]).await;

    grant(&h, &owner, &room, "role", &r, &["CH_PIN"], &[]).await;
    let (_, body) = h
        .get(&format!("/v1/channels/{room}/grants"), &owner.access)
        .await;
    assert_eq!(body.as_array().expect("array").len(), 1, "{body}");

    let (status, body) = grant(&h, &owner, &room, "role", &r, &[], &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.as_array().expect("array").is_empty(), "{body}");
}

// ---------------------------------------------------------------- §12.6

#[tokio::test]
async fn a_room_denied_view_is_absent_from_listings_and_not_found_on_fetch() {
    let h = harness_or_skip!();
    let owner = h.actor("no").await;
    let member = h.actor("nm").await;
    let space = h.space(&owner, "Hidden").await;
    join(&h, &member, &space).await;
    let open = h.room(&owner, &space, "lobby").await;
    let secret = h.room(&owner, &space, "backstage-xyzzy").await;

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
    grant(&h, &owner, &secret, "role", &base, &[], &["CH_VIEW"]).await;

    // 1. Absent from the listing — asserted on the body, not the status.
    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/rooms"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    let listing = body.to_string();
    assert!(
        !listing.contains("backstage-xyzzy"),
        "the hidden room's name leaked into the listing: {listing}"
    );
    assert!(!listing.contains(&secret), "its id leaked: {listing}");
    assert!(
        listing.contains("lobby"),
        "the visible room vanished: {listing}"
    );

    // 2. Direct fetch is not_found, never cap_denied.
    let (status, body) = h
        .get(&format!("/v1/channels/{secret}"), &member.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    assert!(
        body["error"]["detail"]
            .as_object()
            .map_or(true, |d| d.is_empty()),
        "redaction must drop detail: {body}"
    );

    // 3. Its history is equally absent.
    let (status, _) = h
        .get(&format!("/v1/channels/{secret}/posts"), &member.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 4. And posting to it does not confirm it either.
    let (status, _) = h.say(&member, &secret, "anyone there?").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The owner still sees it, so the room genuinely exists.
    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/rooms"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.to_string().contains("backstage-xyzzy"), "{body}");
    let _ = open;
}

#[tokio::test]
async fn an_audit_entry_about_an_invisible_channel_keeps_its_action_and_loses_its_target() {
    // §12.6 rule 6.
    let h = harness_or_skip!();
    let owner = h.actor("au").await;
    let auditor = h.actor("aa").await;
    let space = h.space(&owner, "Auditing").await;
    join(&h, &auditor, &space).await;
    let secret = h.room(&owner, &space, "secret-quux").await;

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

    // The auditor can read the log but cannot see the room.
    let reader = role(&h, &owner, &space, "Auditor", &["AUDIT_VIEW"]).await;
    give(&h, &owner, &space, &auditor, &[&reader]).await;
    grant(&h, &owner, &secret, "role", &base, &[], &["CH_VIEW"]).await;

    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/audit"), &auditor.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let text = body.to_string();
    assert!(
        text.contains("grant.channel"),
        "the action itself must still be visible: {text}"
    );
    assert!(
        !text.contains(&secret),
        "the invisible channel's id leaked through the audit log: {text}"
    );

    // The owner sees the whole entry.
    let (_, body) = h
        .get(&format!("/v1/spaces/{space}/audit"), &owner.access)
        .await;
    assert!(body.to_string().contains(&secret), "{body}");
}

#[tokio::test]
async fn reading_the_audit_log_requires_the_capability() {
    let h = harness_or_skip!();
    let owner = h.actor("ar").await;
    let member = h.actor("am2").await;
    let space = h.space(&owner, "AuditPerms").await;
    join(&h, &member, &space).await;

    let (status, body) = h
        .get(&format!("/v1/spaces/{space}/audit"), &member.access)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["detail"]["capability"], "AUDIT_VIEW");
}

// ---------------------------------------------------------------- §12.7

#[tokio::test]
async fn effective_caps_explains_each_tier_and_agrees_with_the_decision() {
    let h = harness_or_skip!();
    let owner = h.actor("to").await;
    let member = h.actor("tm").await;
    let space = h.space(&owner, "Trace").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "traced").await;

    let muted = role(&h, &owner, &space, "Muted", &[]).await;
    give(&h, &owner, &space, &member, &[&muted]).await;
    grant(&h, &owner, &room, "role", &muted, &[], &["CH_POST"]).await;

    let (status, body) = h
        .get(
            &format!(
                "/v1/channels/{room}/effective-caps?account_id={}",
                member.account_id
            ),
            &owner.access,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let caps: Vec<&str> = body["caps"]
        .as_array()
        .expect("caps")
        .iter()
        .map(|c| c.as_str().expect("str"))
        .collect();
    assert!(caps.contains(&"CH_VIEW"), "{body}");
    assert!(!caps.contains(&"CH_POST"), "{body}");

    let steps: Vec<&str> = body["trace"]
        .as_array()
        .expect("trace")
        .iter()
        .map(|s| s["step"].as_str().expect("step"))
        .collect();
    assert!(steps.iter().any(|s| s.contains("base role")), "{steps:?}");
    assert!(
        steps.iter().any(|s| s.starts_with("channel grants")),
        "{steps:?}"
    );

    // The decision and its explanation must agree: the last step is the answer.
    let last = body["trace"]
        .as_array()
        .expect("trace")
        .last()
        .expect("a step");
    assert_eq!(
        last["caps"], body["caps"],
        "trace disagrees with the result: {body}"
    );

    // A member may ask about themselves and gets the same answer.
    let (status, mine) = h
        .get(
            &format!("/v1/channels/{room}/effective-caps"),
            &member.access,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mine["caps"], body["caps"], "{mine}");
}

#[tokio::test]
async fn asking_about_someone_else_needs_grant_manage() {
    let h = harness_or_skip!();
    let owner = h.actor("qo").await;
    let a = h.actor("qa").await;
    let b = h.actor("qb").await;
    let space = h.space(&owner, "Nosy").await;
    join(&h, &a, &space).await;
    join(&h, &b, &space).await;
    let room = h.room(&owner, &space, "room").await;

    let (status, body) = h
        .get(
            &format!(
                "/v1/channels/{room}/effective-caps?account_id={}",
                b.account_id
            ),
            &a.access,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn effective_caps_does_not_disclose_a_room_the_caller_cannot_see() {
    // The endpoint exists to explain permissions, which makes it the obvious probe for
    // discovering rooms. It must answer exactly as every other channel route does.
    let h = harness_or_skip!();
    let owner = h.actor("do").await;
    let member = h.actor("dm").await;
    let space = h.space(&owner, "NoProbe").await;
    join(&h, &member, &space).await;
    let secret = h.room(&owner, &space, "hidden-plugh").await;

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
    grant(&h, &owner, &secret, "role", &base, &[], &["CH_VIEW"]).await;

    let (status, body) = h
        .get(
            &format!("/v1/channels/{secret}/effective-caps"),
            &member.access,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.to_string().contains("hidden-plugh"), "{body}");
}
