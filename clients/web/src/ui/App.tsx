/**
 * The app shell. RECON_SPEC.md §14.
 *
 * Deliberately thin: the behaviour Phase 9 is judged on lives in `store/` and `gate/`, which
 * are tested without a DOM. This wires those to the panes and nothing more.
 */
import { useEffect, useState } from "react";

import { Caps } from "../api/caps";
import type { DegradedState } from "../gate/states";
import { STATE_COPY } from "../gate/states";
import { db, type LocalPost } from "../store/db";
import * as outbox from "../store/outbox";
import { Composer } from "./Composer";
import { ConversationList, type ConversationRow } from "./ConversationList";
import { StateBanner } from "./StateBanner";
import { Timeline } from "./Timeline";

export interface AppProps {
  accountId: string;
  state: DegradedState;
  attempt?: number;
  conversations: readonly ConversationRow[];
  /** The viewer's capabilities in the selected channel. */
  myCaps: string;
  /** Asked to drain, after a send. */
  onDrain?: () => void;
}

export function App({
  accountId,
  state,
  attempt,
  conversations,
  myCaps,
  onDrain,
}: AppProps): JSX.Element {
  const [selected, setSelected] = useState<string | null>(
    conversations[0]?.channel_id ?? null,
  );
  const [posts, setPosts] = useState<LocalPost[]>([]);
  const [gap, setGap] = useState(false);

  // Reads come from the local store, which is what makes the app browsable offline (§13.3).
  useEffect(() => {
    if (selected === null) return;
    let live = true;
    const load = async (): Promise<void> => {
      const rows = await db.posts.where("channel_id").equals(selected).toArray();
      const channel = await db.channels.get(selected);
      if (!live) return;
      setPosts(rows);
      setGap(channel !== undefined && !channel.contiguous);
    };
    void load();
    // Dexie's observable API would be better here; polling is the honest placeholder and is
    // noted as such rather than presented as the finished reactivity story.
    const timer = setInterval(() => void load(), 400);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [selected, state]);

  const terminal = state !== "connected" && STATE_COPY[state].presentation === "replaces_pane";
  const selectedRow = conversations.find((c) => c.channel_id === selected);

  return (
    <div className="h-app">
      <header className="h-app__bar">
        {/* The wordmark is a placeholder: §14 requires an original commissioned or generated
            mark, and a typeset name is not that. Recorded as outstanding rather than passed
            off as the identity. */}
        <span className="h-wordmark">Hearth</span>
        <StateBanner state={state} {...(attempt === undefined ? {} : { attempt })} />
      </header>

      <div className="h-app__body">
        <aside className="h-app__rail">
          <ConversationList
            rows={conversations}
            selectedId={selected}
            onSelect={setSelected}
          />
        </aside>

        <main className="h-app__main" aria-label="Conversation">
          {terminal ? (
            // "Never a blank pane": the state replaces the conversation with words and an
            // action, not with nothing.
            <StateBanner state={state} />
          ) : selectedRow === undefined ? (
            <p className="h-timeline__empty">Pick a conversation to get started.</p>
          ) : (
            <>
              <Timeline
                posts={posts}
                hasHistoryGap={gap}
                onRetry={(key) => void outbox.retry(key)}
                onDiscard={(key) => void outbox.discard(key)}
                onLoadHistory={() => setGap(false)}
              />
              <Composer
                myCaps={myCaps}
                state={state}
                channelName={selectedRow.label}
                onSend={async (body) => {
                  await outbox.enqueuePost(selectedRow.channel_id, accountId, body);
                  onDrain?.();
                }}
              />
            </>
          )}
        </main>
      </div>
    </div>
  );
}

/** Exported for the shell test: what the viewer may do, for driving affordances. */
export function affordances(myCaps: string): { canPost: boolean; canAttach: boolean } {
  const caps = Caps.parse(myCaps);
  return { canPost: caps.has("CH_POST"), canAttach: caps.has("CH_ATTACH") };
}
