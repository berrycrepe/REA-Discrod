//! Read cursors. RECON_SPEC.md §8.4.
//!
//! A cursor is one `read_seq` per (account, channel), shared by every device that account is
//! signed in on — assumption **I3**, still unobserved.

/// Merges a reported read position into the stored one.
///
/// **Max-merge: a cursor only ever moves forward.** Two devices for one account report
/// independently and in no guaranteed order; a phone that was offline for an hour will
/// eventually report a position behind the desktop's. Taking the maximum means a late report
/// cannot resurrect messages the person has already read, which is the failure people
/// actually notice. The cost is that "mark as unread" cannot be a cursor write — it needs its
/// own operation, which is honest, because it is a different intent.
#[must_use]
pub const fn merge(stored: i64, reported: i64) -> i64 {
    if reported > stored {
        reported
    } else {
        stored
    }
}

/// Clamps a reported position to what the channel actually has.
///
/// A client that reports a `read_seq` past `seq_head` — through a bug, a replayed request, or
/// deliberately — would otherwise permanently suppress every post up to that number as they
/// arrive.
#[must_use]
pub const fn clamp(reported: i64, seq_head: i64) -> i64 {
    if reported > seq_head {
        seq_head
    } else if reported < 0 {
        0
    } else {
        reported
    }
}

/// Whether a channel has anything unread at this position.
#[must_use]
pub const fn is_unread(seq_head: i64, read_seq: i64) -> bool {
    seq_head > read_seq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_only_moves_forward() {
        assert_eq!(merge(10, 20), 20);
        assert_eq!(merge(20, 10), 20, "a late device must not unread messages");
        assert_eq!(merge(20, 20), 20);
    }

    #[test]
    fn a_position_past_the_head_is_clamped() {
        assert_eq!(clamp(999, 10), 10);
        assert_eq!(clamp(5, 10), 5);
        assert_eq!(clamp(-1, 10), 0);
    }

    #[test]
    fn unread_is_strictly_greater() {
        assert!(is_unread(11, 10));
        assert!(!is_unread(10, 10));
        assert!(!is_unread(0, 0));
    }
}
