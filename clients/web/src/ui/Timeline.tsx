/**
 * The message timeline, with three-state post rendering. RECON_SPEC.md §13.3.
 *
 * A post is `pending`, `confirmed` or `failed`, and each looks different without relying on
 * colour (§14): pending is dimmed and labelled, failed carries its reason and two actions.
 */
import type { LocalPost } from "../store/db";
import { STATE_COPY } from "../gate/states";

export interface TimelineProps {
  posts: readonly LocalPost[];
  /** Divider for `history_gap`, when the locally-held history is not contiguous. */
  hasHistoryGap?: boolean;
  onLoadHistory?: () => void;
  onRetry?: (idemKey: string) => void;
  onDiscard?: (idemKey: string) => void;
}

/**
 * Orders the timeline.
 *
 * Confirmed posts sort by `seq`, which the server allocates and which is the only total order
 * there is. Pending posts have no `seq` yet, so they sort after everything confirmed, by the
 * time they were typed — which is also where the person who just typed them expects to look.
 */
export function ordered(posts: readonly LocalPost[]): LocalPost[] {
  const confirmed = posts.filter((p) => p.seq !== null).sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0));
  const queued = posts
    .filter((p) => p.seq === null)
    .sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at));
  return [...confirmed, ...queued];
}

export function Timeline({
  posts,
  hasHistoryGap = false,
  onLoadHistory,
  onRetry,
  onDiscard,
}: TimelineProps): JSX.Element {
  const rows = ordered(posts);

  return (
    <div className="h-timeline">
      {/* §13.5: `history_gap` is always visible rather than quietly showing an incomplete
          timeline. It sits at the top because that is where the missing stretch begins. */}
      {hasHistoryGap && (
        <div className="h-gap" role="status">
          <span className="h-gap__glyph" aria-hidden="true">
            ⋯
          </span>
          <span>{STATE_COPY.history_gap.detail}</span>
          <button type="button" onClick={onLoadHistory}>
            {STATE_COPY.history_gap.action}
          </button>
        </div>
      )}

      <ol className="h-timeline__list">
        {rows.map((post) => (
          <li key={post.id} className={`h-post h-post--${post.state}`} data-state={post.state}>
            {post.deleted_at !== null ? (
              // A tombstone: the row survives so `seq` stays dense (§8.6 D3). Saying so beats
              // a gap the reader cannot account for.
              <em className="h-post__tombstone">This message was deleted.</em>
            ) : (
              <p className="h-post__body">{post.body}</p>
            )}

            {post.state === "pending" && (
              // Labelled in words, not only dimmed: §14 forbids meaning by appearance alone,
              // and a dimmed post is indistinguishable from a styling choice.
              <span className="h-post__status">
                <span aria-hidden="true">◌ </span>
                Sending…
              </span>
            )}

            {post.state === "failed" && (
              <div className="h-post__failure" role="alert">
                <span aria-hidden="true">! </span>
                <strong>{STATE_COPY.send_failed.title}</strong>{" "}
                <span>{post.failure ?? "It could not be sent."}</span>
                <span className="h-post__actions">
                  <button type="button" onClick={() => onRetry?.(post.idem_key ?? post.id)}>
                    Try again
                  </button>
                  <button type="button" onClick={() => onDiscard?.(post.idem_key ?? post.id)}>
                    Discard
                  </button>
                </span>
              </div>
            )}
          </li>
        ))}
      </ol>

      {rows.length === 0 && (
        // "Never a blank pane", even when there is genuinely nothing: an empty channel and a
        // failure to load must not look the same.
        <p className="h-timeline__empty">No messages here yet. Say something.</p>
      )}
    </div>
  );
}
