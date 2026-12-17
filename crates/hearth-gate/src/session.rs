//! Gateway session records. RECON_SPEC.md §13.1, §13.2.
//!
//! A session outlives the socket that created it. That is the whole point: a client whose
//! network dropped reconnects with `RESUME`, presents its session id and its per-stream
//! acknowledgements, and receives exactly what it missed.
//!
//! # Storage
//!
//! §13.1 specifies Redis, keyed by session with the session's TTL. This implements the
//! registry behind a trait with an **in-process** implementation, because a single-binary
//! deployment — which §16's assumed answer makes the target — has nowhere else to put it and
//! gains nothing from a network hop.
//!
//! The limitation is real and worth stating plainly: with more than one gateway process, a
//! client that reconnects to a different instance will not find its session and will be told
//! to re-`AUTH`. That is a correct, visible degradation rather than a silent gap, but it does
//! mean horizontal scaling needs the Redis implementation before it is useful. The trait is
//! the seam.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hearth_domain::clock::Timestamp;
use hearth_proto::frame::{Ack, StreamName, StreamRef};

/// A live or resumable session.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub session_id: uuid::Uuid,
    pub account_id: uuid::Uuid,
    /// High-water mark per stream: what the client has confirmed it holds.
    pub acks: HashMap<StreamRef, i64>,
    pub subscriptions: Vec<StreamRef>,
    /// When this session stops being resumable.
    pub expires_at: Timestamp,
    /// Creation order, assigned by the store. Callers pass 0.
    ///
    /// Not `expires_at` and not the id: every beat pushes `expires_at` forward, so it tracks
    /// last activity rather than age, and two sessions created in the same millisecond share
    /// a UUIDv7 timestamp. Supersession has to name *an* oldest session unambiguously, so the
    /// store assigns a counter.
    pub created_order: u64,
    /// False once a newer connection supersedes it, or the client closes cleanly.
    pub resumable: bool,
}

impl SessionRecord {
    #[must_use]
    pub fn ack_for(&self, stream: StreamRef) -> i64 {
        self.acks.get(&stream).copied().unwrap_or(0)
    }
}

/// Why a resume was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeRejection {
    /// No such session, or it expired. The client must re-`AUTH`.
    Unknown,
    /// The session belongs to a different account. Treated exactly like `Unknown` on the
    /// wire: confirming that a session id exists would let an attacker probe for valid ids.
    WrongAccount,
    /// Superseded by a newer connection, or closed cleanly.
    NotResumable,
}

/// Session storage.
pub trait SessionStore: Send + Sync + std::fmt::Debug {
    /// Registers a new session.
    fn create(&self, record: SessionRecord);

    fn get(&self, session_id: uuid::Uuid) -> Option<SessionRecord>;

    /// Records acknowledgements. Monotonic: a lower seq for a stream is ignored rather than
    /// applied, because an out-of-order beat must not rewind the high-water mark and cause a
    /// later resume to replay events the client already had.
    fn ack(&self, session_id: uuid::Uuid, acks: &[Ack], now: Timestamp);

    fn set_subscriptions(&self, session_id: uuid::Uuid, streams: Vec<StreamRef>);

    /// Marks a session unresumable and removes it.
    fn destroy(&self, session_id: uuid::Uuid);

    /// Marks a session unresumable without removing it, so a resume attempt can be answered
    /// distinctly from an unknown id.
    fn mark_not_resumable(&self, session_id: uuid::Uuid);

    /// Extends the resume window. Called on every beat.
    fn touch(&self, session_id: uuid::Uuid, now: Timestamp);

    /// Sessions for one account, oldest first, used to enforce the connection cap (§10.4).
    fn sessions_for_account(&self, account_id: uuid::Uuid) -> Vec<uuid::Uuid>;

    /// Drops expired sessions. Called opportunistically rather than on a timer: a process
    /// with no connections has nothing to clean, and one with connections sweeps often
    /// enough on its own.
    fn sweep(&self, now: Timestamp);
}

/// In-process [`SessionStore`].
#[derive(Debug, Default)]
pub struct MemorySessionStore {
    inner: Mutex<HashMap<uuid::Uuid, SessionRecord>>,
    next_order: std::sync::atomic::AtomicU64,
}

impl MemorySessionStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn shared() -> Arc<dyn SessionStore> {
        Arc::new(Self::new())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<uuid::Uuid, SessionRecord>> {
        // A poisoned lock means another thread panicked while holding it. The map is a plain
        // collection with no broken invariant to preserve, so recovering is strictly better
        // than propagating a panic into every later connection.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SessionStore for MemorySessionStore {
    fn create(&self, mut record: SessionRecord) {
        record.created_order = self
            .next_order
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.lock().insert(record.session_id, record);
    }

    fn get(&self, session_id: uuid::Uuid) -> Option<SessionRecord> {
        self.lock().get(&session_id).cloned()
    }

    fn ack(&self, session_id: uuid::Uuid, acks: &[Ack], now: Timestamp) {
        let mut guard = self.lock();
        if let Some(record) = guard.get_mut(&session_id) {
            for ack in acks {
                let entry = record.acks.entry(ack.stream_ref()).or_insert(0);
                // Monotonic. See the trait docs.
                *entry = (*entry).max(ack.seq);
            }
            record.expires_at = now
                + chrono::Duration::from_std(crate::limits::RESUME_WINDOW)
                    .unwrap_or_else(|_| chrono::Duration::minutes(30));
        }
    }

    fn set_subscriptions(&self, session_id: uuid::Uuid, streams: Vec<StreamRef>) {
        let mut guard = self.lock();
        if let Some(record) = guard.get_mut(&session_id) {
            record.subscriptions = streams;
        }
    }

    fn destroy(&self, session_id: uuid::Uuid) {
        self.lock().remove(&session_id);
    }

    fn mark_not_resumable(&self, session_id: uuid::Uuid) {
        let mut guard = self.lock();
        if let Some(record) = guard.get_mut(&session_id) {
            record.resumable = false;
        }
    }

    fn touch(&self, session_id: uuid::Uuid, now: Timestamp) {
        self.ack(session_id, &[], now);
    }

    fn sessions_for_account(&self, account_id: uuid::Uuid) -> Vec<uuid::Uuid> {
        let guard = self.lock();
        let mut found: Vec<&SessionRecord> = guard
            .values()
            .filter(|r| r.account_id == account_id)
            .collect();
        // Creation order, which is what 4409 means by "oldest". See `created_order`.
        found.sort_by_key(|r| r.created_order);
        found.iter().map(|r| r.session_id).collect()
    }

    fn sweep(&self, now: Timestamp) {
        self.lock().retain(|_, r| r.expires_at > now);
    }
}

/// Parses a stream reference from its database representation.
#[must_use]
pub fn stream_name_from_db(kind: &str) -> Option<StreamName> {
    match kind {
        "space" => Some(StreamName::Space),
        "channel" => Some(StreamName::Channel),
        "account" => Some(StreamName::Account),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // A fixture that cannot build its input has no test to run, so panicking is the correct
    // outcome rather than something to handle.
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn now() -> Timestamp {
        "2026-01-01T00:00:00Z".parse().expect("timestamp")
    }

    fn record(account: u8) -> SessionRecord {
        SessionRecord {
            session_id: uuid::Uuid::new_v4(),
            account_id: uuid::Uuid::from_bytes([account; 16]),
            acks: HashMap::new(),
            subscriptions: Vec::new(),
            expires_at: now() + chrono::Duration::minutes(30),
            created_order: 0,
            resumable: true,
        }
    }

    fn channel(n: u8) -> StreamRef {
        StreamRef {
            stream: StreamName::Channel,
            id: uuid::Uuid::from_bytes([n; 16]),
        }
    }

    #[test]
    fn acknowledgements_only_move_forward() {
        // The property resume correctness rests on. An out-of-order beat must not rewind the
        // high-water mark, or the next resume replays events the client already applied.
        let store = MemorySessionStore::new();
        let rec = record(1);
        let id = rec.session_id;
        store.create(rec);

        store.ack(
            id,
            &[Ack {
                stream: StreamName::Channel,
                id: channel(7).id,
                seq: 50,
            }],
            now(),
        );
        store.ack(
            id,
            &[Ack {
                stream: StreamName::Channel,
                id: channel(7).id,
                seq: 20,
            }],
            now(),
        );
        assert_eq!(store.get(id).expect("session").ack_for(channel(7)), 50);
    }

    #[test]
    fn an_unacknowledged_stream_reads_as_zero() {
        // So a fresh subscription replays from the beginning rather than from nothing.
        let store = MemorySessionStore::new();
        let rec = record(1);
        let id = rec.session_id;
        store.create(rec);
        assert_eq!(store.get(id).expect("session").ack_for(channel(3)), 0);
    }

    #[test]
    fn a_beat_extends_the_resume_window() {
        let store = MemorySessionStore::new();
        let mut rec = record(1);
        rec.expires_at = now() + chrono::Duration::seconds(5);
        let id = rec.session_id;
        store.create(rec);

        store.touch(id, now() + chrono::Duration::minutes(1));
        let extended = store.get(id).expect("session").expires_at;
        assert!(
            extended > now() + chrono::Duration::minutes(30),
            "a beat must push the window out from *now*, not from creation"
        );
    }

    #[test]
    fn sweeping_removes_only_expired_sessions() {
        let store = MemorySessionStore::new();
        let fresh = record(1);
        let mut stale = record(1);
        stale.expires_at = now() - chrono::Duration::seconds(1);
        let (fresh_id, stale_id) = (fresh.session_id, stale.session_id);
        store.create(fresh);
        store.create(stale);

        store.sweep(now());
        assert!(store.get(fresh_id).is_some());
        assert!(
            store.get(stale_id).is_none(),
            "an expired session must not resume"
        );
    }

    #[test]
    fn sessions_for_an_account_are_listed_in_creation_order() {
        // 4409 supersedes the oldest, so this order is load-bearing. Every record here shares
        // one expiry and one creation millisecond — exactly the case that made an
        // expiry-ordered list arbitrary.
        let store = MemorySessionStore::new();
        let mut ids = Vec::new();
        for _ in 0..5 {
            let rec = record(1);
            ids.push(rec.session_id);
            store.create(rec);
        }
        store.create(record(2)); // another account, must not appear

        let listed = store.sessions_for_account(uuid::Uuid::from_bytes([1; 16]));
        assert_eq!(
            listed, ids,
            "identical expiries must not make the order arbitrary"
        );
    }

    #[test]
    fn a_beat_does_not_change_a_sessions_place_in_the_queue() {
        // Ordering by expiry would let an active session become the "oldest" merely because a
        // quiet one was created later, superseding the wrong connection.
        let store = MemorySessionStore::new();
        let first = record(1);
        let second = record(1);
        let (first_id, second_id) = (first.session_id, second.session_id);
        store.create(first);
        store.create(second);

        store.touch(second_id, now() + chrono::Duration::minutes(10));
        store.touch(first_id, now() + chrono::Duration::minutes(20));

        assert_eq!(
            store.sessions_for_account(uuid::Uuid::from_bytes([1; 16])),
            vec![first_id, second_id]
        );
    }

    #[test]
    fn destroying_a_session_makes_it_unresumable() {
        let store = MemorySessionStore::new();
        let rec = record(1);
        let id = rec.session_id;
        store.create(rec);
        store.destroy(id);
        assert!(store.get(id).is_none());
    }

    #[test]
    fn marking_not_resumable_keeps_the_record() {
        // So a superseded session can be answered distinctly from an id that never existed.
        let store = MemorySessionStore::new();
        let rec = record(1);
        let id = rec.session_id;
        store.create(rec);
        store.mark_not_resumable(id);
        let found = store.get(id).expect("record kept");
        assert!(!found.resumable);
    }

    #[test]
    fn database_stream_kinds_map_onto_wire_names() {
        // A mismatch here would resume against the wrong rows.
        assert_eq!(stream_name_from_db("channel"), Some(StreamName::Channel));
        assert_eq!(stream_name_from_db("space"), Some(StreamName::Space));
        assert_eq!(stream_name_from_db("account"), Some(StreamName::Account));
        assert_eq!(stream_name_from_db("nonsense"), None);
    }
}
