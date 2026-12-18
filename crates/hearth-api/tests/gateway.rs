//! Phase 3 integration tests. RECON_SPEC.md §15 Phase 3 done-criteria.
//!
//! > **Done when:** account A posts and account B sees it live; killing B's socket for 5
//! > minutes and resuming replays exactly the missed posts, with no duplicates and no gaps; a
//! > 10,000-event gap produces `RESYNC` instead of a replay; each close code produces the
//! > documented client action.
//!
//! These run against a real listening socket, because none of the above is observable through
//! an in-process router.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod common;

use common::gate::{Ended, GateClient};
use hearth_proto::frame::{Ready, StreamName};
use hearth_proto::gate::{CloseCode, Op};

fn channel_stream(id: &str) -> serde_json::Value {
    serde_json::json!({ "stream": "channel", "id": id })
}

/// Connects, authenticates, and returns the client plus its `READY`.
async fn connect_and_auth(
    base: &str,
    token: &str,
    subscribe: Vec<serde_json::Value>,
) -> (GateClient, Ready) {
    let (mut client, hello) = GateClient::connect(base).await;
    assert!(hello.heartbeat_ms > 0, "HELLO must advertise a heartbeat");
    client
        .send(
            Op::Auth,
            serde_json::json!({ "access_token": token, "subscribe": subscribe }),
        )
        .await;
    let ready = client.expect_op(Op::Ready).await;
    let ready: Ready = ready.payload().expect("ready payload");
    (client, ready)
}

// ---------------------------------------------------------------- handshake

#[tokio::test]
async fn hello_arrives_before_anything_is_sent() {
    // §10.3 divergence 3: `gate_url` is in HELLO, not READY, so a draining server can
    // redirect a client that has not yet proved who it is.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let (_client, hello) = GateClient::connect(&server.base).await;
    assert_eq!(
        hello.resume_window_s,
        hearth_gate::limits::RESUME_WINDOW.as_secs()
    );
    assert!(
        hello.heartbeat_ms >= 1000,
        "a sub-second heartbeat would be absurd"
    );
}

#[tokio::test]
async fn an_unsupported_protocol_version_closes_4426() {
    // Close, not an HTTP error: §10.3 gives 4426 the meaning "prompt for a client update",
    // and an HTTP failure has no place in that taxonomy.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let mut client =
        GateClient::connect_silent(&format!("{}/v1/gate?v=99&encoding=json", server.base)).await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::UnsupportedVersion.code())
    );
}

#[tokio::test]
async fn an_unsupported_encoding_closes_4426() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let mut client =
        GateClient::connect_silent(&format!("{}/v1/gate?v=1&encoding=etf", server.base)).await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::UnsupportedVersion.code())
    );
}

#[tokio::test]
async fn a_bad_token_closes_4401() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let (mut client, _) = GateClient::connect(&server.base).await;
    client
        .send(
            Op::Auth,
            serde_json::json!({ "access_token": "not.a.token" }),
        )
        .await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::AuthFailed.code()),
        "a bad token must be 4401, so the client refreshes rather than giving up"
    );
}

#[tokio::test]
async fn a_malformed_frame_closes_4400() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let (mut client, _) = GateClient::connect(&server.base).await;
    client.send_raw("{not json at all").await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::MalformedFrame.code())
    );
}

#[tokio::test]
async fn a_server_only_op_from_a_client_closes_4400() {
    // A client sending READY is forging state, not making a request.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let (mut client, _) = GateClient::connect(&server.base).await;
    client.send_raw(r#"{"op":2,"d":{}}"#).await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::MalformedFrame.code())
    );
}

#[tokio::test]
async fn an_unknown_opcode_closes_4400() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let (mut client, _) = GateClient::connect(&server.base).await;
    client.send_raw(r#"{"op":99}"#).await;
    assert_eq!(
        client.expect_end().await,
        Ended::Close(CloseCode::MalformedFrame.code())
    );
}

#[tokio::test]
async fn ready_reports_the_account_its_spaces_and_stream_heads() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gready").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.say(&owner, &room_id, "Before connecting.").await;

    let (_client, ready) =
        connect_and_auth(&server.base, &owner.access, vec![channel_stream(&room_id)]).await;

    assert_eq!(ready.account_id.to_string(), owner.account_id);
    assert!(ready.spaces.iter().any(|s| s.to_string() == space_id));

    // The head tells a client immediately whether its cache is behind, without waiting for
    // an event that may never come.
    let head = ready
        .heads
        .iter()
        .find(|a| a.id.to_string() == room_id)
        .expect("the subscribed room's head must be reported");
    assert_eq!(head.seq, 1, "one post was created before connecting");

    // Every account is implicitly subscribed to its own stream, so session revocations
    // cannot be missed by a client that forgot to ask.
    assert!(
        ready
            .heads
            .iter()
            .any(|a| a.stream == StreamName::Account && a.id.to_string() == owner.account_id),
        "the account's own stream must always be subscribed: {:?}",
        ready.heads
    );
}

#[tokio::test]
async fn subscribing_to_a_room_you_cannot_see_is_silently_dropped() {
    // Filtered rather than refused: a client asking for one stale room should keep the rest
    // of its subscriptions. The omission is visible through `heads`.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gowner").await;
    let stranger = h.actor("gstranger").await;
    let space_id = h.space(&owner, "Private").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (_client, ready) = connect_and_auth(
        &server.base,
        &stranger.access,
        vec![channel_stream(&room_id)],
    )
    .await;
    assert!(
        !ready.heads.iter().any(|a| a.id.to_string() == room_id),
        "a room the account cannot see must not be subscribed: {:?}",
        ready.heads
    );
    // But the connection lives, with the account's own stream.
    assert_eq!(ready.heads.len(), 1);
}

// ---------------------------------------------------------------- live delivery

#[tokio::test]
async fn account_a_posts_and_account_b_sees_it_live() {
    // RECON_SPEC.md §15 Phase 3, first clause.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let a = h.actor("glivea").await;
    let b = h.actor("gliveb").await;
    let space_id = h.space(&a, "Hearth HQ").await;
    let room_id = h.room(&a, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &b.access,
        serde_json::json!({}),
    )
    .await;

    let (mut listener, _) =
        connect_and_auth(&server.base, &b.access, vec![channel_stream(&room_id)]).await;

    let (status, post) = h.say(&a, &room_id, "Live from A.").await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{post}");

    let event = listener.expect_op(Op::Event).await;
    assert_eq!(event.t.as_deref(), Some("post.created"));
    assert_eq!(event.s, post["seq"].as_i64());
    let d = event.d.expect("event payload");
    assert_eq!(d["stream"], "channel");
    assert_eq!(d["id"], room_id);
    assert_eq!(d["d"]["post_id"], post["id"]);
}

#[tokio::test]
async fn a_heartbeat_is_acknowledged_and_records_the_high_water_mark() {
    // §10.3 divergence 1: acks ride on heartbeats, which is what makes resume exact.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gbeat").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (mut client, _) =
        connect_and_auth(&server.base, &owner.access, vec![channel_stream(&room_id)]).await;

    client.send(Op::Beat, serde_json::json!({})).await;
    let ack = client.expect_op(Op::BeatAck).await;
    assert!(ack.d.is_none(), "BEAT_ACK carries no payload");

    client
        .send(
            Op::Beat,
            serde_json::json!({ "acks": [{ "stream": "channel", "id": room_id, "seq": 3 }] }),
        )
        .await;
    client.expect_op(Op::BeatAck).await;
}

#[tokio::test]
async fn unsubscribing_stops_delivery() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gunsub").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (mut client, _) =
        connect_and_auth(&server.base, &owner.access, vec![channel_stream(&room_id)]).await;

    h.say(&owner, &room_id, "Heard.").await;
    client.expect_op(Op::Event).await;

    client
        .send(
            Op::Unsubscribe,
            serde_json::json!({ "streams": [{ "stream": "channel", "id": room_id }] }),
        )
        .await;
    // Give the resubscribe a moment to take effect before posting.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    h.say(&owner, &room_id, "Not heard.").await;

    // A beat proves the connection is alive, and its ack must arrive with no event ahead of
    // it — which is what shows the unsubscribe took effect rather than merely being slow.
    client.send(Op::Beat, serde_json::json!({})).await;
    match client.next().await {
        Ok(frame) => assert_eq!(
            frame.op,
            Op::BeatAck,
            "an unsubscribed stream still delivered: {:?}",
            frame.d
        ),
        Err(ended) => panic!("connection ended: {ended:?}"),
    }
}

#[tokio::test]
async fn typing_is_delivered_and_never_logged() {
    // §13.1: ephemeral frames have no place in the event log.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let a = h.actor("gtypea").await;
    let b = h.actor("gtypeb").await;
    let space_id = h.space(&a, "Hearth HQ").await;
    let room_id = h.room(&a, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &b.access,
        serde_json::json!({}),
    )
    .await;

    let (mut listener, _) =
        connect_and_auth(&server.base, &b.access, vec![channel_stream(&room_id)]).await;
    let (mut typer, _) =
        connect_and_auth(&server.base, &a.access, vec![channel_stream(&room_id)]).await;

    typer
        .send(
            Op::Typing,
            // A forged account_id must be overwritten, not trusted.
            serde_json::json!({ "channel_id": room_id, "account_id": b.account_id }),
        )
        .await;

    let event = listener.expect_op(Op::Event).await;
    assert_eq!(event.t.as_deref(), Some("typing"));
    let d = event.d.expect("payload");
    assert_eq!(
        d["d"]["account_id"], a.account_id,
        "the server must stamp the real author, not the claimed one"
    );
    assert_eq!(event.s, Some(0), "an ephemeral frame has no log position");

    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM event WHERE kind = 'typing'")
        .fetch_one(&h.pool)
        .await
        .expect("count");
    assert_eq!(logged, 0, "typing must never reach the event log");
}

#[tokio::test]
async fn an_unknown_presence_status_faults_without_closing() {
    // A fault reports a problem the connection survives; the close taxonomy is for problems
    // it does not.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gpres").await;
    let (mut client, _) = connect_and_auth(&server.base, &owner.access, vec![]).await;

    client
        .send(
            Op::Presence,
            serde_json::json!({ "status": "interpretive-dance" }),
        )
        .await;
    let fault = client.expect_op(Op::Fault).await;
    let fault: hearth_proto::frame::Fault = fault.payload().expect("fault payload");
    assert_eq!(fault.code, "validation_failed");
    assert!(!fault.retryable);

    // Still alive.
    client.send(Op::Beat, serde_json::json!({})).await;
    client.expect_op(Op::BeatAck).await;
}

// ---------------------------------------------------------------- resume

#[tokio::test]
async fn resuming_after_a_drop_replays_exactly_the_missed_posts() {
    // RECON_SPEC.md §15 Phase 3, second clause: no duplicates and no gaps.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let a = h.actor("gresa").await;
    let b = h.actor("gresb").await;
    let space_id = h.space(&a, "Hearth HQ").await;
    let room_id = h.room(&a, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &b.access,
        serde_json::json!({}),
    )
    .await;

    let (mut listener, ready) =
        connect_and_auth(&server.base, &b.access, vec![channel_stream(&room_id)]).await;
    let session_id = ready.session_id;

    // Receive and acknowledge two posts.
    for i in 1..=2 {
        h.say(&a, &room_id, &format!("seen {i}")).await;
        let event = listener.expect_op(Op::Event).await;
        assert_eq!(event.s, Some(i));
    }
    listener
        .send(
            Op::Beat,
            serde_json::json!({ "acks": [{ "stream": "channel", "id": room_id, "seq": 2 }] }),
        )
        .await;
    listener.expect_op(Op::BeatAck).await;

    // A network drop: no close frame, which §13.2 says stays resumable.
    listener.drop_without_closing();

    // Five posts arrive while B is away.
    for i in 3..=7 {
        h.say(&a, &room_id, &format!("missed {i}")).await;
    }

    // Five minutes pass, well inside the 30-minute resume window.
    h.clock.advance(chrono::Duration::minutes(5));

    let (mut resumed, _) = GateClient::connect(&server.base).await;
    resumed
        .send(
            Op::Resume,
            serde_json::json!({
                "session_id": session_id,
                "access_token": b.access,
                "acks": [{ "stream": "channel", "id": room_id, "seq": 2 }],
            }),
        )
        .await;

    let (events, count) = resumed.collect_until_resumed().await;
    let seqs: Vec<i64> = events.iter().filter_map(|e| e.s).collect();
    assert_eq!(
        seqs,
        vec![3, 4, 5, 6, 7],
        "replay must be exactly the missed posts, in order"
    );
    assert_eq!(count, 5, "RESUMED must report the replay length");

    // And the live connection continues from there with no gap.
    h.say(&a, &room_id, "after resume").await;
    let event = resumed.expect_op(Op::Event).await;
    assert_eq!(event.s, Some(8));
}

#[tokio::test]
async fn a_clean_close_destroys_the_session() {
    // §13.2, deliberately: 1000/1001 means "I am leaving", so the close code carries intent
    // and the server does not have to guess.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gclean").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;

    let (client, ready) =
        connect_and_auth(&server.base, &owner.access, vec![channel_stream(&room_id)]).await;
    let session_id = ready.session_id;
    client.close_cleanly().await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    let (mut again, _) = GateClient::connect(&server.base).await;
    again
        .send(
            Op::Resume,
            serde_json::json!({ "session_id": session_id, "access_token": owner.access }),
        )
        .await;
    assert_eq!(
        again.expect_end().await,
        Ended::Close(CloseCode::AuthFailed.code()),
        "a cleanly closed session must not resume"
    );
}

#[tokio::test]
async fn resuming_someone_elses_session_is_indistinguishable_from_an_unknown_one() {
    // Distinguishing them would let an attacker probe for live session ids.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let victim = h.actor("gvictim").await;
    let attacker = h.actor("gattack").await;

    let (_client, ready) = connect_and_auth(&server.base, &victim.access, vec![]).await;

    let mut real = GateClient::connect(&server.base).await.0;
    real.send(
        Op::Resume,
        serde_json::json!({ "session_id": ready.session_id, "access_token": attacker.access }),
    )
    .await;
    let stolen = real.expect_end().await;

    let mut fake = GateClient::connect(&server.base).await.0;
    fake.send(
        Op::Resume,
        serde_json::json!({
            "session_id": uuid::Uuid::now_v7(),
            "access_token": attacker.access,
        }),
    )
    .await;
    let invented = fake.expect_end().await;

    assert_eq!(stolen, invented, "the two must be indistinguishable");
    assert_eq!(stolen, Ended::Close(CloseCode::AuthFailed.code()));
}

#[tokio::test]
async fn an_expired_session_cannot_resume() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gexpire").await;
    let (client, ready) = connect_and_auth(&server.base, &owner.access, vec![]).await;
    client.drop_without_closing();

    // Past the 30-minute resume window.
    h.clock.advance(chrono::Duration::minutes(31));

    let (mut again, _) = GateClient::connect(&server.base).await;
    again
        .send(
            Op::Resume,
            serde_json::json!({
                "session_id": ready.session_id,
                "access_token": owner.access,
            }),
        )
        .await;
    assert_eq!(
        again.expect_end().await,
        Ended::Close(CloseCode::AuthFailed.code()),
        "an expired session sends the client to a fresh AUTH"
    );
}

#[tokio::test]
async fn a_large_gap_produces_resync_instead_of_a_replay() {
    // RECON_SPEC.md §15 Phase 3, third clause.
    //
    // Posting 2,000 messages over HTTP would make this test take minutes, so the gap is
    // created by advancing the channel's sequence head directly — the resume path reads
    // `stream_head`, so this exercises exactly the comparison under test.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gresync").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.say(&owner, &room_id, "One real post.").await;

    let (client, ready) =
        connect_and_auth(&server.base, &owner.access, vec![channel_stream(&room_id)]).await;
    client.drop_without_closing();

    // The client acknowledges seq 1 below, so the head must sit more than the threshold
    // above *that*, not above zero: a gap of exactly the threshold does not exceed it.
    let acked = 1;
    let oversized = acked + hearth_gate::limits::RESYNC_STREAM_THRESHOLD + 1;
    sqlx::query(
        "UPDATE stream_head SET head = $2 WHERE stream_kind = 'channel' AND stream_id = $1",
    )
    .bind(uuid::Uuid::parse_str(&room_id).expect("uuid"))
    .bind(oversized)
    .execute(&h.pool)
    .await
    .expect("widen the gap");

    let (mut again, _) = GateClient::connect(&server.base).await;
    again
        .send(
            Op::Resume,
            serde_json::json!({
                "session_id": ready.session_id,
                "access_token": owner.access,
                "acks": [{ "stream": "channel", "id": room_id, "seq": acked }],
            }),
        )
        .await;

    let resync = again.expect_op(Op::Resync).await;
    let resync: hearth_proto::frame::Resync = resync.payload().expect("resync payload");
    assert!(
        resync
            .streams
            .iter()
            .any(|s| s.id.to_string() == room_id && s.stream == StreamName::Channel),
        "the oversized stream must be named: {resync:?}"
    );
    assert!(!resync.reason.is_empty());

    // §10.3 divergence 2: the session survives a RESYNC. The client refetches over REST and
    // keeps going, rather than tearing everything down.
    let (events, count) = again.collect_until_resumed().await;
    assert!(events.is_empty(), "a RESYNC must not also replay");
    assert_eq!(count, 0);

    again.send(Op::Beat, serde_json::json!({})).await;
    again.expect_op(Op::BeatAck).await;
}

#[tokio::test]
async fn resume_reauthorizes_every_stream() {
    // Permissions can change while a client is away. A resume that trusted the stored
    // subscription list would keep delivering from a room the account has lost.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gperma").await;
    let guest = h.actor("gpermb").await;
    let space_id = h.space(&owner, "Hearth HQ").await;
    let room_id = h.room(&owner, &space_id, "general").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &guest.access,
        serde_json::json!({}),
    )
    .await;

    let (client, ready) =
        connect_and_auth(&server.base, &guest.access, vec![channel_stream(&room_id)]).await;
    assert!(ready.heads.iter().any(|a| a.id.to_string() == room_id));
    client.drop_without_closing();

    // The guest is banned while away.
    h.post(
        &format!("/v1/spaces/{space_id}/bans"),
        &owner.access,
        serde_json::json!({ "account_id": guest.account_id }),
    )
    .await;

    let (mut again, _) = GateClient::connect(&server.base).await;
    again
        .send(
            Op::Resume,
            serde_json::json!({
                "session_id": ready.session_id,
                "access_token": guest.access,
                "acks": [{ "stream": "channel", "id": room_id, "seq": 0 }],
            }),
        )
        .await;
    let (events, _) = again.collect_until_resumed().await;
    assert!(
        events.is_empty(),
        "a banned account must not be replayed room events"
    );

    // And nothing new arrives either.
    h.say(&owner, &room_id, "After the ban.").await;
    again.send(Op::Beat, serde_json::json!({})).await;
    match again.next().await {
        Ok(frame) => assert_eq!(
            frame.op,
            Op::BeatAck,
            "a banned account still received an event: {:?}",
            frame.d
        ),
        Err(ended) => panic!("connection ended: {ended:?}"),
    }
}

// ---------------------------------------------------------------- limits

#[tokio::test]
async fn a_ninth_connection_supersedes_the_oldest() {
    // §10.4. Superseding rather than refusing: a client that leaked connections must still
    // be able to open a working one.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gconn").await;

    let mut sessions = Vec::new();
    let mut clients = Vec::new();
    for _ in 0..hearth_gate::limits::MAX_CONNECTIONS_PER_ACCOUNT {
        let (client, ready) = connect_and_auth(&server.base, &owner.access, vec![]).await;
        sessions.push(ready.session_id);
        clients.push(client);
    }

    let (_extra, _) = connect_and_auth(&server.base, &owner.access, vec![]).await;

    // The oldest is no longer resumable, and says so distinctly: 4409 is terminal, telling
    // the client to stop rather than reconnect in a loop.
    let oldest = sessions[0];
    let mut probe = GateClient::connect(&server.base).await.0;
    probe
        .send(
            Op::Resume,
            serde_json::json!({ "session_id": oldest, "access_token": owner.access }),
        )
        .await;
    assert_eq!(
        probe.expect_end().await,
        Ended::Close(CloseCode::SessionSuperseded.code())
    );
}

#[tokio::test]
async fn exceeding_the_command_rate_limit_faults_with_a_retry_hint() {
    // §10.4: a fault first, with `retry_after_ms`. Closing on a brief burst would punish it
    // as harshly as a sustained flood.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("grate").await;
    let (mut client, _) = connect_and_auth(&server.base, &owner.access, vec![]).await;

    // The budget covers post-handshake commands only, so AUTH did not consume any of it:
    // exceeding it takes one frame *more* than the budget, not the budget itself.
    for _ in 0..=hearth_gate::limits::RATE_LIMIT_FRAMES {
        client
            .send(Op::Presence, serde_json::json!({ "status": "online" }))
            .await;
    }

    // Each accepted presence echoes back on the account's own stream — deliberate, since the
    // account's other sessions need it — so those events are skipped rather than failed on.
    let fault = client.find_op(Op::Fault).await;
    let fault: hearth_proto::frame::Fault = fault.payload().expect("fault payload");
    assert_eq!(fault.code, "rate_limited");
    assert!(fault.retryable, "a rate limit is temporary by definition");
    let after = fault.retry_after_ms.expect("retry_after_ms must be set");
    assert!(
        after <= hearth_gate::limits::RATE_LIMIT_WINDOW.as_millis() as u64,
        "retry_after {after} exceeds the window"
    );
}

#[tokio::test]
async fn heartbeats_are_exempt_from_the_rate_limit() {
    // Otherwise the limit would cause the heartbeat timeout it exists to prevent.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gbeatlimit").await;
    let (mut client, _) = connect_and_auth(&server.base, &owner.access, vec![]).await;

    for i in 0..(hearth_gate::limits::RATE_LIMIT_FRAMES + 20) {
        client.send(Op::Beat, serde_json::json!({})).await;
        let frame = client
            .next()
            .await
            .unwrap_or_else(|e| panic!("beat {i} ended the connection: {e:?}"));
        assert_eq!(frame.op, Op::BeatAck, "beat {i} was rate limited");
    }
}

#[tokio::test]
async fn close_codes_classify_into_the_documented_client_actions() {
    // §10.3's table exists to prevent reconnect loops, so the classification is asserted
    // rather than left to a reader of the enum.
    use hearth_proto::gate::Recovery;

    assert_eq!(CloseCode::Forbidden.recovery(), Recovery::Terminal);
    assert_eq!(CloseCode::SessionSuperseded.recovery(), Recovery::Terminal);
    assert_eq!(CloseCode::UnsupportedVersion.recovery(), Recovery::Terminal);
    assert_eq!(CloseCode::AuthFailed.recovery(), Recovery::Reauthenticate);
    for transient in [
        CloseCode::HeartbeatTimeout,
        CloseCode::RateLimited,
        CloseCode::ServerError,
        CloseCode::Draining,
    ] {
        assert_eq!(transient.recovery(), Recovery::Resume, "{transient:?}");
    }
    assert_eq!(CloseCode::MalformedFrame.recovery(), Recovery::FreshSession);
    assert!(
        CloseCode::Draining.reconnect_immediately(),
        "a drain asked the client to move; making it wait extends the outage"
    );
}

// ---------------------------------------------------------------- Phase 5

#[tokio::test]
async fn a_chat_stream_delivers_to_participants_and_nobody_else() {
    // §12.5 over the socket as well as over REST. The gateway resolves channel streams
    // through the same `channel_access`, so this is really a test that it does — a second
    // authorization path for the socket is exactly the bug this asserts against.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let a = h.actor("gca").await;
    let b = h.actor("gcb").await;
    let outsider = h.actor("gcx").await;

    let (status, chat) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [b.account_id] }),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{chat}");
    let chat_id = chat["id"].as_str().expect("id").to_owned();

    let (mut participant, _) =
        connect_and_auth(&server.base, &b.access, vec![channel_stream(&chat_id)]).await;
    let (mut stranger, ready) = connect_and_auth(
        &server.base,
        &outsider.access,
        vec![channel_stream(&chat_id)],
    )
    .await;

    // The outsider's subscription is dropped rather than refused, and `READY.heads` is how
    // they can tell: the chat is simply not in it.
    let heads: Vec<String> = ready.heads.iter().map(|ack| ack.id.to_string()).collect();
    assert!(
        !heads.contains(&chat_id),
        "a chat stream was granted to a non-participant: {heads:?}"
    );

    let (status, post) = h.say(&a, &chat_id, "Private line.").await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{post}");

    let event = participant.find_op(Op::Event).await;
    assert_eq!(event.t.as_deref(), Some("post.created"), "{event:?}");

    // Nothing reaches the outsider. Checked by asking for a frame and expecting the wait to
    // come back empty rather than by trusting the subscription filter.
    assert!(
        stranger.try_next().await.is_none(),
        "a non-participant received a chat event"
    );
}

#[tokio::test]
async fn ready_reports_the_accounts_chats() {
    // Without this a client must call REST before it can subscribe to its own direct
    // messages, on every reconnect.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let a = h.actor("gra").await;
    let b = h.actor("grb").await;

    let (_, chat) = h
        .post(
            "/v1/chats",
            &a.access,
            serde_json::json!({ "participant_ids": [b.account_id] }),
        )
        .await;
    let chat_id = chat["id"].as_str().expect("id").to_owned();

    let (_, ready) = connect_and_auth(&server.base, &a.access, vec![]).await;
    let chats: Vec<String> = ready.chats.iter().map(ToString::to_string).collect();
    assert!(chats.contains(&chat_id), "{chats:?}");

    // And the other participant's READY carries it too.
    let (_, theirs) = connect_and_auth(&server.base, &b.access, vec![]).await;
    assert!(theirs.chats.iter().any(|c| c.to_string() == chat_id));
}

#[tokio::test]
async fn a_thread_stream_follows_its_parent_rooms_visibility() {
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gto").await;
    let member = h.actor("gtm").await;
    let space_id = h.space(&owner, "Gate Threads").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &member.access,
        serde_json::json!({}),
    )
    .await;
    let room_id = h.room(&owner, &space_id, "general").await;
    let (_, post) = h.say(&owner, &room_id, "root").await;
    let post_id = post["id"].as_str().expect("id").to_owned();

    let (status, thread) = h
        .post(
            &format!("/v1/posts/{post_id}/thread"),
            &owner.access,
            serde_json::json!({ "access": "members" }),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{thread}");
    let thread_id = thread["id"].as_str().expect("id").to_owned();

    // A member of the room who is not in the 'members' thread gets no stream for it.
    let (_, ready) = connect_and_auth(
        &server.base,
        &member.access,
        vec![channel_stream(&thread_id)],
    )
    .await;
    let heads: Vec<String> = ready.heads.iter().map(|ack| ack.id.to_string()).collect();
    assert!(
        !heads.contains(&thread_id),
        "a members-only thread stream leaked: {heads:?}"
    );
}

#[tokio::test]
async fn ready_reports_read_cursors_and_omits_invisible_channels() {
    // §8.4 and §12.6 rule 8 over the socket. A reconnecting client paints badges from the
    // first frame; a channel it can no longer view is absent, not zeroed.
    let h = harness_or_skip!();
    let server = h.serve().await;
    let owner = h.actor("gcu-o").await;
    let member = h.actor("gcu-m").await;
    let space_id = h.space(&owner, "Gate Cursors").await;
    h.post(
        &format!("/v1/spaces/{space_id}/join"),
        &member.access,
        serde_json::json!({}),
    )
    .await;
    let open_room = h.room(&owner, &space_id, "general").await;
    let hidden_room = h.room(&owner, &space_id, "backstage").await;
    h.say(&owner, &open_room, "one").await;
    h.say(&owner, &hidden_room, "two").await;

    // The member reads both while both are visible.
    for room in [&open_room, &hidden_room] {
        let (status, body) = h
            .req(
                "PUT",
                &format!("/v1/channels/{room}/cursor"),
                Some(&member.access),
                Some(serde_json::json!({ "read_seq": 1 })),
                &[],
            )
            .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    }

    let (_, ready) = connect_and_auth(&server.base, &member.access, vec![]).await;
    let seen: Vec<String> = ready
        .cursors
        .iter()
        .map(|c| c.channel_id.to_string())
        .collect();
    assert!(seen.contains(&open_room), "{seen:?}");
    assert!(seen.contains(&hidden_room), "{seen:?}");

    // Now hide one.
    let (_, roles) = h
        .get(&format!("/v1/spaces/{space_id}/roles"), &owner.access)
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
        &format!("/v1/channels/{hidden_room}/grants"),
        Some(&owner.access),
        Some(serde_json::json!({
            "subject_kind": "role", "subject_id": base,
            "allow": [], "deny": ["CH_VIEW"],
        })),
        &[],
    )
    .await;

    let (_, ready) = connect_and_auth(&server.base, &member.access, vec![]).await;
    let seen: Vec<String> = ready
        .cursors
        .iter()
        .map(|c| c.channel_id.to_string())
        .collect();
    assert!(
        seen.contains(&open_room),
        "the visible cursor vanished: {seen:?}"
    );
    assert!(
        !seen.contains(&hidden_room),
        "a cursor leaked a channel the member cannot see: {seen:?}"
    );
}
