/**
 * The unified conversation list. RECON_SPEC.md §14, first planned departure.
 *
 * §14: "a single unified conversation list that merges spaces and chats by recency". The
 * genre convention is two separate lists — spaces in a rail, direct messages elsewhere — and
 * this deliberately does not follow it: what someone wants next is almost always the most
 * recent conversation, whichever kind it is.
 */
export interface ConversationRow {
  channel_id: string;
  kind: "room" | "thread" | "chat";
  /** What to call it: a room's name, or the other participant's handle for a chat. */
  label: string;
  /** The space it belongs to, for rooms and threads. */
  spaceName?: string;
  /** For sorting. */
  lastActivity: string;
  unread: number;
  mentions: number;
}

export interface ConversationListProps {
  rows: readonly ConversationRow[];
  selectedId: string | null;
  onSelect: (channelId: string) => void;
}

/** Most recent first, whatever kind it is. */
export function byRecency(rows: readonly ConversationRow[]): ConversationRow[] {
  return [...rows].sort((a, b) => Date.parse(b.lastActivity) - Date.parse(a.lastActivity));
}

/** Words per kind, so the kind is never conveyed by an icon or colour alone (§14). */
const KIND_LABEL: Record<ConversationRow["kind"], string> = {
  room: "Room",
  thread: "Thread",
  chat: "Direct message",
};

export function ConversationList({
  rows,
  selectedId,
  onSelect,
}: ConversationListProps): JSX.Element {
  const ordered = byRecency(rows);

  return (
    <nav className="h-convos" aria-label="Conversations">
      <ul className="h-convos__list">
        {ordered.map((row) => (
          <li key={row.channel_id}>
            <button
              type="button"
              className="h-convos__row"
              aria-current={row.channel_id === selectedId ? "true" : undefined}
              onClick={() => onSelect(row.channel_id)}
            >
              <span className="h-visually-hidden">{KIND_LABEL[row.kind]}: </span>
              <span className="h-convos__label">{row.label}</span>
              {row.spaceName !== undefined && (
                <span className="h-convos__space"> in {row.spaceName}</span>
              )}
              {row.mentions > 0 && (
                // The count is the signal, not a coloured dot, and it is spelled out for a
                // screen reader rather than left as a bare number.
                <span className="h-convos__mentions">
                  <span aria-hidden="true">{row.mentions}</span>
                  <span className="h-visually-hidden">
                    {row.mentions} mention{row.mentions === 1 ? "" : "s"}
                  </span>
                </span>
              )}
              {row.mentions === 0 && row.unread > 0 && (
                <span className="h-convos__unread">
                  <span aria-hidden="true">{row.unread}</span>
                  <span className="h-visually-hidden">{row.unread} unread</span>
                </span>
              )}
            </button>
          </li>
        ))}
      </ul>
      {ordered.length === 0 && <p className="h-convos__empty">Nothing here yet.</p>}
    </nav>
  );
}
