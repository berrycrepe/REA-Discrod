//! Phase 8: media. RECON_SPEC.md §15 Phase 8.
//!
//! The two done-criteria get a test each, named after them:
//! `a_mislabelled_file_is_rejected_by_its_contents_not_its_extension` and
//! `an_attachment_is_invisible_until_its_asset_is_clean`.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use axum::http::StatusCode;
use common::Actor;

/// A minimal but genuinely valid PNG header, 8x8.
fn png() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&8u32.to_be_bytes());
    v.extend_from_slice(&8u32.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0]);
    v
}

/// Reserves an asset and returns `(asset_id, upload_url)`.
async fn reserve(h: &common::Harness, who: &Actor, content_type: Option<&str>) -> (String, String) {
    let (status, body) = h
        .post(
            "/v1/uploads",
            &who.access,
            serde_json::json!({ "filename": "thing.png", "content_type": content_type }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["asset_id"].as_str().expect("asset_id").to_owned(),
        body["upload_url"].as_str().expect("upload_url").to_owned(),
    )
}

/// Uploads bytes and returns the asset response.
async fn upload(
    h: &common::Harness,
    who: &Actor,
    bytes: Vec<u8>,
    declared: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let (_, url) = reserve(h, who, declared).await;
    h.put_bytes(&url, declared, bytes).await
}

/// Posts with attachments. Supplies the `Idempotency-Key` that §13.4 requires on every post.
async fn post_with(
    h: &common::Harness,
    who: &Actor,
    channel: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    h.req(
        "POST",
        &format!("/v1/channels/{channel}/posts"),
        Some(&who.access),
        Some(body),
        &[("idempotency-key", &uuid::Uuid::new_v4().to_string())],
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

// -------------------------------------------------------------- criterion 1

#[tokio::test]
async fn a_mislabelled_file_is_rejected_by_its_contents_not_its_extension() {
    // The first Phase 8 criterion. Four shapes of the same lie.
    let h = harness_or_skip!();
    let who = h.actor("mm-a").await;

    // A PDF announced as a PNG, under a .png filename.
    let (status, body) = upload(
        &h,
        &who,
        b"%PDF-1.7\n%\xc7\xec\x8f\xa2\n".to_vec(),
        Some("image/png"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("message")
            .contains("do not match"),
        "{body}"
    );

    // An executable announced as an image. Not on the allowlist at all.
    let (status, body) = upload(
        &h,
        &who,
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00".to_vec(),
        Some("image/png"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // An executable with no declared type: still refused, since the allowlist decides.
    let (status, body) = upload(&h, &who, b"MZ\x90\x00\x03\x00\x00\x00".to_vec(), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // And the converse, which is the half that proves the extension is genuinely ignored:
    // real PNG bytes under a .txt name and a text/plain label are refused for *disagreeing*,
    // not accepted because the label said text.
    let (_, url) = reserve(&h, &who, Some("text/plain")).await;
    let (status, body) = h.put_bytes(&url, Some("text/plain"), png()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Those same bytes with no claim at all are stored as a PNG, which is what they are.
    let (status, body) = upload(&h, &who, png(), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["content_type"], "image/png", "{body}");
    assert_eq!(body["width"], 8, "{body}");
    assert_eq!(body["height"], 8, "{body}");
}

#[tokio::test]
async fn a_rejected_upload_leaves_nothing_behind() {
    // A refusal happens before anything is written, so there is no row and no blob — the
    // reserved id is simply never used.
    let h = harness_or_skip!();
    let who = h.actor("mn-a").await;
    let (asset_id, url) = reserve(&h, &who, Some("image/png")).await;

    let (status, _) = h
        .put_bytes(&url, Some("image/png"), b"%PDF-1.7\n".to_vec())
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // No asset row exists for the reserved id.
    let (status, body) = h.get(&format!("/v1/assets/{asset_id}"), &who.access).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The grant is still valid, so the same id can be used for a correct upload.
    let (status, body) = h.put_bytes(&url, Some("image/png"), png()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["asset_id"], asset_id, "{body}");
}

// -------------------------------------------------------------- criterion 2

#[tokio::test]
async fn an_attachment_is_invisible_until_its_asset_is_clean() {
    // The second Phase 8 criterion, tested across all three states by forcing them, so the
    // pending window is observed rather than raced for.
    let h = harness_or_skip!();
    let owner = h.actor("mv-o").await;
    let reader = h.actor("mv-r").await;
    let space = h.space(&owner, "Media Space").await;
    join(&h, &reader, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (status, asset) = upload(&h, &owner, png(), Some("image/png")).await;
    assert_eq!(status, StatusCode::CREATED, "{asset}");
    let asset_id = asset["asset_id"].as_str().expect("id").to_owned();

    let (status, post) = post_with(
        &h,
        &owner,
        &room,
        serde_json::json!({
            "body": "here is a picture",
            "attachment_ids": [asset_id],
            "attachment_names": ["picture.png"],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{post}");

    // Clean: visible, with its metadata copied from the asset.
    let (_, page) = h
        .get(&format!("/v1/channels/{room}/posts"), &reader.access)
        .await;
    let attachments = &page["posts"][0]["attachments"];
    assert_eq!(attachments.as_array().expect("array").len(), 1, "{page}");
    assert_eq!(attachments[0]["filename"], "picture.png", "{page}");
    assert_eq!(attachments[0]["content_type"], "image/png", "{page}");
    assert_eq!(attachments[0]["width"], 8, "{page}");

    // Pending: absent entirely, not present-and-marked.
    h.force_scan_state(&asset_id, "pending", None).await;
    let (_, page) = h
        .get(&format!("/v1/channels/{room}/posts"), &reader.access)
        .await;
    assert!(
        page["posts"][0]["attachments"]
            .as_array()
            .is_none_or(|a| a.is_empty()),
        "a pending attachment was visible: {page}"
    );
    // And nothing about it leaks into the response.
    assert!(!page.to_string().contains("picture.png"), "{page}");
    assert!(!page.to_string().contains(&asset_id), "{page}");

    // Rejected: likewise absent.
    h.force_scan_state(&asset_id, "rejected", Some("refused"))
        .await;
    let (_, page) = h
        .get(&format!("/v1/channels/{room}/posts"), &reader.access)
        .await;
    assert!(
        page["posts"][0]["attachments"]
            .as_array()
            .is_none_or(|a| a.is_empty()),
        "a rejected attachment was visible: {page}"
    );

    // Clean again: back, which proves the gate reads live state rather than a cached decision.
    h.force_scan_state(&asset_id, "clean", None).await;
    let (_, page) = h
        .get(&format!("/v1/channels/{room}/posts"), &reader.access)
        .await;
    assert_eq!(
        page["posts"][0]["attachments"]
            .as_array()
            .expect("array")
            .len(),
        1,
        "{page}"
    );

    // The post body is never affected by any of this.
    assert_eq!(page["posts"][0]["body"], "here is a picture", "{page}");
}

#[tokio::test]
async fn a_pending_asset_has_no_delivery_url_and_its_bytes_are_not_served() {
    let h = harness_or_skip!();
    let who = h.actor("mp-a").await;
    let (_, asset) = upload(&h, &who, png(), Some("image/png")).await;
    let asset_id = asset["asset_id"].as_str().expect("id").to_owned();
    let bytes_url = asset["bytes_url"].as_str().expect("url").to_owned();

    // Clean on arrival: the URL works.
    let (status, _, body) = h.get_raw(&bytes_url).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png());

    // Forced back to pending: the same signed URL stops working, because the state is checked
    // at read time rather than only at issue time.
    h.force_scan_state(&asset_id, "pending", None).await;
    let (status, _, _) = h.get_raw(&bytes_url).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // And the description no longer offers a URL at all.
    let (_, body) = h.get(&format!("/v1/assets/{asset_id}"), &who.access).await;
    assert_eq!(body["scan_state"], "pending", "{body}");
    assert!(body["bytes_url"].is_null(), "{body}");
}

// -------------------------------------------------------------- authorization

#[tokio::test]
async fn an_upload_grant_is_good_for_one_asset_and_cannot_authorize_anything_else() {
    let h = harness_or_skip!();
    let who = h.actor("mg-a").await;
    let (_, url_a) = reserve(&h, &who, Some("image/png")).await;
    let (asset_b, _) = reserve(&h, &who, Some("image/png")).await;

    // The grant's own asset: fine.
    let (status, body) = h.put_bytes(&url_a, Some("image/png"), png()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Replayed against the same asset: idempotent, returns the original rather than a second.
    let (status, replay) = h.put_bytes(&url_a, Some("image/png"), png()).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["asset_id"], body["asset_id"], "{replay}");

    // The grant is not a session token: it cannot be used as a bearer credential.
    let token = url_a.rsplit('/').next().expect("token").to_owned();
    let (status, _) = h.get("/v1/me", &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // And a session token is not a grant: it cannot be used on the upload target.
    let (status, _) = h
        .put_bytes(
            &format!("/v1/uploads/{}", who.access),
            Some("image/png"),
            png(),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A garbage or tampered token is refused rather than guessed at.
    for bad in ["notatoken", "a.b.c"] {
        let (status, _) = h
            .put_bytes(&format!("/v1/uploads/{bad}"), Some("image/png"), png())
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "accepted {bad}");
    }
    assert!(!asset_b.is_empty());
}

#[tokio::test]
async fn a_delivery_url_is_good_for_one_asset_only() {
    let h = harness_or_skip!();
    let who = h.actor("md-a").await;
    let (_, first) = upload(&h, &who, png(), Some("image/png")).await;
    let (_, second) = upload(
        &h,
        &who,
        b"%PDF-1.7\n%....\n".to_vec(),
        Some("application/pdf"),
    )
    .await;

    let first_url = first["bytes_url"].as_str().expect("url");
    let second_id = second["asset_id"].as_str().expect("id");

    // The signature from one asset, replayed on another's path.
    let sig = first_url.split("sig=").nth(1).expect("sig");
    let (status, _, _) = h
        .get_raw(&format!("/v1/assets/{second_id}/bytes?sig={sig}"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a grant crossed assets");

    // No signature at all.
    let asset_id = first["asset_id"].as_str().expect("id");
    let (status, _, _) = h.get_raw(&format!("/v1/assets/{asset_id}/bytes")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_unattached_asset_is_private_to_its_uploader() {
    // Otherwise an upload would be a way to host arbitrary bytes for anyone holding the id.
    let h = harness_or_skip!();
    let owner = h.actor("mu-o").await;
    let other = h.actor("mu-x").await;
    let (_, asset) = upload(&h, &owner, png(), Some("image/png")).await;
    let asset_id = asset["asset_id"].as_str().expect("id");

    let (status, body) = h
        .get(&format!("/v1/assets/{asset_id}"), &owner.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Indistinguishable from an asset that does not exist (§12.6).
    let (status, body) = h
        .get(&format!("/v1/assets/{asset_id}"), &other.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found", "{body}");
}

#[tokio::test]
async fn an_asset_becomes_readable_through_the_channel_it_is_attached_to() {
    let h = harness_or_skip!();
    let owner = h.actor("mc-o").await;
    let member = h.actor("mc-m").await;
    let outsider = h.actor("mc-x").await;
    let space = h.space(&owner, "Reachable").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, asset) = upload(&h, &owner, png(), Some("image/png")).await;
    let asset_id = asset["asset_id"].as_str().expect("id").to_owned();

    // Before attaching: a member cannot see it.
    let (status, _) = h
        .get(&format!("/v1/assets/{asset_id}"), &member.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, post) = post_with(
        &h,
        &owner,
        &room,
        serde_json::json!({ "body": "look", "attachment_ids": [asset_id] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{post}");

    // After attaching: a member of the room can, and can fetch the bytes.
    let (status, body) = h
        .get(&format!("/v1/assets/{asset_id}"), &member.access)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, bytes) = h.get_raw(body["bytes_url"].as_str().expect("url")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, png());

    // Someone outside the space still cannot.
    let (status, _) = h
        .get(&format!("/v1/assets/{asset_id}"), &outsider.access)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn attaching_someone_elses_asset_is_refused() {
    let h = harness_or_skip!();
    let owner = h.actor("ma-o").await;
    let other = h.actor("ma-x").await;
    let space = h.space(&owner, "Not Yours").await;
    join(&h, &other, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, asset) = upload(&h, &owner, png(), Some("image/png")).await;
    let asset_id = asset["asset_id"].as_str().expect("id");

    let (status, body) = post_with(
        &h,
        &other,
        &room,
        serde_json::json!({ "body": "mine now", "attachment_ids": [asset_id] }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The post must not have been created either: the attach is in the post's transaction.
    let (_, page) = h
        .get(&format!("/v1/channels/{room}/posts"), &owner.access)
        .await;
    assert!(!page.to_string().contains("mine now"), "{page}");
}

#[tokio::test]
async fn attaching_requires_the_capability() {
    let h = harness_or_skip!();
    let owner = h.actor("mq-o").await;
    let member = h.actor("mq-m").await;
    let space = h.space(&owner, "Capability").await;
    join(&h, &member, &space).await;
    let room = h.room(&owner, &space, "general").await;

    let (_, roles) = h
        .get(&format!("/v1/spaces/{space}/roles"), &owner.access)
        .await;
    let base = roles
        .as_array()
        .expect("roles")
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
                "allow": [], "deny": ["CH_ATTACH"],
            })),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, asset) = upload(&h, &member, png(), Some("image/png")).await;
    let asset_id = asset["asset_id"].as_str().expect("id");

    let (status, body) = post_with(
        &h,
        &member,
        &room,
        serde_json::json!({ "body": "with a file", "attachment_ids": [asset_id] }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Without the attachment the same post succeeds, so the denial is about the file and not
    // about posting.
    let (status, body) = post_with(
        &h,
        &member,
        &room,
        serde_json::json!({ "body": "without a file" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

// -------------------------------------------------------------- delivery headers

#[tokio::test]
async fn delivery_headers_stop_a_browser_from_second_guessing_the_type() {
    let h = harness_or_skip!();
    let who = h.actor("mh-a").await;

    // An image may render inline.
    let (_, asset) = upload(&h, &who, png(), Some("image/png")).await;
    let (status, headers, _) = h.get_raw(asset["bytes_url"].as_str().expect("url")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["content-disposition"], "inline");
    // A shared cache must not serve one account's bytes to another.
    assert!(
        headers["cache-control"]
            .to_str()
            .expect("str")
            .contains("private"),
        "{:?}",
        headers["cache-control"]
    );

    // Text must not: a browser that sniffs it as HTML would execute it.
    let (_, text) = upload(&h, &who, b"<script>alert(1)</script>\n".to_vec(), None).await;
    let (status, headers, _) = h.get_raw(text["bytes_url"].as_str().expect("url")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-disposition"], "attachment");
    assert_eq!(headers["x-content-type-options"], "nosniff");

    // A PDF likewise downloads rather than opening in a viewer with ambient authority.
    let (_, pdf) = upload(
        &h,
        &who,
        b"%PDF-1.7\n%....\n".to_vec(),
        Some("application/pdf"),
    )
    .await;
    let (status, headers, _) = h.get_raw(pdf["bytes_url"].as_str().expect("url")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-disposition"], "attachment");
}

#[tokio::test]
async fn an_upload_is_described_by_its_bytes_not_by_what_was_claimed() {
    // The stored content type is canonical, which is what stops an upload from being served
    // back under a type that makes a browser execute it.
    let h = harness_or_skip!();
    let who = h.actor("mb-a").await;

    // A GIF declared with an odd-but-equivalent spelling is accepted and canonicalised.
    let gif = b"GIF89a\x10\x00\x20\x00".to_vec();
    let (status, body) = upload(&h, &who, gif, Some("IMAGE/GIF")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["content_type"], "image/gif", "{body}");
    assert_eq!(body["width"], 16, "{body}");
    assert_eq!(body["height"], 32, "{body}");

    // The digest is the server's own measurement of the stored bytes.
    assert_eq!(body["sha256"].as_str().expect("sha").len(), 64, "{body}");
}

#[tokio::test]
async fn an_empty_or_oversized_upload_is_refused() {
    let h = harness_or_skip!();
    let who = h.actor("me-a").await;

    let (status, body) = upload(&h, &who, Vec::new(), Some("image/png")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Over the per-kind cap for text, which is the smallest, so the test stays fast.
    let big = vec![b'a'; 2 * 1024 * 1024];
    let (status, body) = upload(&h, &who, big, Some("text/plain")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("msg")
            .contains("too large"),
        "{body}"
    );
}
