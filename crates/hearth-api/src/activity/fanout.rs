//! Notification fan-out. RECON_SPEC.md §15 Phase 6, §12.6 rule 8.
//!
//! Runs after a post commits, not inside its transaction. The post is the thing the author is
//! waiting on; fan-out can be retried, and `notify_job`'s (post, account) primary key makes
//! retrying safe. Holding the write transaction open across a per-recipient capability
//! resolution would also mean a busy room's posts serialize behind each other's fan-out.

use std::collections::HashSet;

use hearth_domain::caps::Caps;
use hearth_domain::ids::{AccountId, ChannelId, PostId, SpaceId};
use hearth_domain::mention::Mentions;
use hearth_domain::notify::{self, Level, Outcome, Resolved, Targeting};

use crate::access;
use crate::error::ApiResult;
use crate::state::AppState;

/// The default level for a channel of this kind.
///
/// A room can hold hundreds of people, so defaulting it to `All` makes joining a busy space an
/// immediate flood the person then has to go and switch off. A chat or a thread you are in is
/// the opposite: you are there because you are in the conversation.
fn default_level(kind: &str) -> Level {
    match kind {
        "chat" | "thread" => Level::All,
        _ => Level::Mentions,
    }
}

/// Resolves the preference in force for one account in one channel.
pub async fn resolved_for(
    state: &AppState,
    account_id: AccountId,
    space_id: Option<SpaceId>,
    channel_id: ChannelId,
    kind: &str,
) -> ApiResult<Resolved> {
    let prefs =
        hearth_store::notify::prefs_for_channel(&state.db, account_id, space_id, channel_id)
            .await?;
    Ok(notify::resolve(default_level(kind), &prefs))
}

/// Who a post could possibly reach, before any capability or preference check.
///
/// For a chat or a `'members'` thread this is the member list. For a room it is the space's
/// membership — **only** when the post broadcasts or mentions a role, because otherwise the
/// candidate set is just the accounts named, and walking every member of a large space to
/// deliver one direct mention is wasted work.
async fn candidates(
    state: &AppState,
    channel: &hearth_store::channel::ChannelRow,
    space_id: Option<SpaceId>,
    mentions: &hearth_store::notify::StoredMentions,
    reply_target: Option<AccountId>,
) -> ApiResult<Vec<AccountId>> {
    let mut set: HashSet<AccountId> = HashSet::new();

    match channel.kind.as_str() {
        "chat" => {
            for id in hearth_store::channel::channel_members(&state.db, channel.id).await? {
                set.insert(id);
            }
        }
        _ => {
            // Threads and rooms: start from the people named.
            set.extend(mentions.accounts.iter().copied());
            set.extend(reply_target);

            let needs_everyone = mentions.broadcast || !mentions.roles.is_empty();
            if let Some(space_id) = space_id {
                if needs_everyone {
                    for id in hearth_store::space::member_ids(&state.db, space_id).await? {
                        set.insert(id);
                    }
                } else if channel.kind == "thread" {
                    // Thread participants get ordinary activity notifications; that is what
                    // the participation list is for (§12.5.1).
                    for id in hearth_store::channel::channel_members(&state.db, channel.id).await? {
                        set.insert(id);
                    }
                }
            }

            // A room post with no mentions still notifies anyone whose level is `All`, but
            // finding them means consulting preferences for every member. That is the one
            // case where the candidate set has to be the whole space.
            if !needs_everyone && channel.kind == "room" {
                if let Some(space_id) = space_id {
                    for id in
                        hearth_store::notify::accounts_wanting_all(&state.db, space_id, channel.id)
                            .await?
                    {
                        set.insert(id);
                    }
                }
            }
        }
    }

    Ok(set.into_iter().collect())
}

/// Decides and enqueues notifications for one post.
///
/// Returns how many jobs were enqueued, for logging and for tests. Errors are returned rather
/// than swallowed: the caller logs them and the post still stands, because a notification that
/// did not go out is not a reason to reject a message that is already stored.
pub async fn fan_out(
    state: &AppState,
    post_id: PostId,
    channel: &hearth_store::channel::ChannelRow,
    space_id: Option<SpaceId>,
    author: Option<AccountId>,
    mentions: &Mentions,
) -> ApiResult<usize> {
    let now = state.clock.now();

    // A reply pings the quoted post's author unless the author opted out. Read from the
    // stored post rather than trusting the client, and only when the quoted post is in the
    // same channel — a reply across channels must not become a notification that discloses
    // one the reader cannot see (§12.6 rule 5).
    let post = hearth_store::post::find_post(&state.db, post_id).await?;
    let reply_target = match post.as_ref().and_then(|p| p.reply_to_id) {
        Some(quoted_id) if post.as_ref().is_some_and(|p| p.reply_pings) => {
            hearth_store::post::find_post(&state.db, quoted_id)
                .await?
                .filter(|q| q.channel_id == channel.id && q.deleted_at.is_none())
                .and_then(|q| q.author_id)
        }
        _ => None,
    };

    let stored = hearth_store::notify::StoredMentions {
        accounts: mentions.accounts.clone(),
        roles: mentions.roles.clone(),
        broadcast: mentions.broadcast,
    };

    let recipients = candidates(state, channel, space_id, &stored, reply_target).await?;
    let mut enqueued = 0usize;

    for recipient in recipients {
        // The capability resolver, per recipient. §12.6 rule 8 is why this cannot be
        // approximated by "is a member": a member denied CH_VIEW on this channel must get no
        // notification and no badge.
        let can_view = match access::channel_access(state, channel.id, recipient).await {
            Ok(a) => a.caps.contains(Caps::CH_VIEW),
            Err(_) => false,
        };

        let blocked = author.is_some_and(|a| a != recipient)
            && match author {
                Some(a) => hearth_store::block::blocked_between(&state.db, recipient, a).await?,
                None => false,
            };

        let pref = resolved_for(state, recipient, space_id, channel.id, &channel.kind).await?;

        let mut targeting = Targeting {
            direct: stored.accounts.contains(&recipient) || reply_target == Some(recipient),
            via_broadcast: stored.broadcast,
            ..Targeting::default()
        };
        if !stored.roles.is_empty() {
            if let Some(space_id) = space_id {
                let held = hearth_store::role::roles_of(&state.db, space_id, recipient).await?;
                targeting.via_role = held.iter().any(|h| stored.roles.contains(&h.id));
            }
        }

        // §12.5.1 membership path 3: being @-mentioned in a thread adds you to it.
        //
        // Done here rather than in the post's transaction because the spec's condition is
        // "if it can view the thread", which needs the capability resolver per mentioned
        // account — and `can_view` above has just run it. Resolving N accounts inside a write
        // transaction holding row locks would be the same work in a worse place.
        //
        // The consequence is that the row lands after the post commits, so a fan-out failure
        // loses the follow. That is acceptable precisely because, for a `'room'` thread,
        // `channel_member` is a *participation* list for notification routing and not an
        // access list — a lost row costs someone an auto-follow, never visibility. For a
        // `'members'` thread, where it would be an access list, this path does not apply at
        // all.
        if channel.kind == "thread"
            // Only `'room'` threads. §12.5.1 makes explicit addition "the only inbound path
            // besides creation" for a `'members'` thread, so a mention must not be a way in
            // — otherwise anyone who could post in the parent room could admit themselves to
            // a private thread by naming themselves in it.
            && channel.thread_access.as_deref() != Some("members")
            // Direct mentions only, deliberately. `stored.accounts` rather than
            // `targeting.direct`, which also covers a reply ping — the spec's path is
            // "@-mentioned", and a reply is not that. Role mentions and `@all` are excluded
            // for the same reason plus a practical one: `@all` would add an entire space to
            // one thread's participation list, turning a mention into an unbounded write.
            && stored.accounts.contains(&recipient)
            // The spec's own condition. For a thread this already incorporates parent-room
            // `CH_VIEW`, because thread access resolves through the parent.
            && can_view
        {
            hearth_store::channel::add_channel_member(&state.db, channel.id, recipient, now)
                .await?;
        }

        let outcome = notify::decide(recipient, author, can_view, blocked, &pref, targeting, now);

        if outcome.counts_as_mention() {
            hearth_store::notify::increment_mentions(&state.db, recipient, channel.id, now).await?;
        }
        if outcome.delivers()
            && hearth_store::notify::enqueue(
                &state.db,
                post_id,
                recipient,
                channel.id,
                matches!(outcome, Outcome::Mention),
                now,
            )
            .await?
        {
            enqueued += 1;
        }
    }

    Ok(enqueued)
}
