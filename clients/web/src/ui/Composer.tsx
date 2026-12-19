/**
 * The composer. RECON_SPEC.md §13.3 and §13.5.
 *
 * Stays editable offline and under slow mode — both rows of §13.5 say so explicitly, and it is
 * the point of the outbox: writing is never blocked on the network, only sending is.
 */
import { useState } from "react";

import { Caps } from "../api/caps";
import { STATE_COPY, type DegradedState } from "../gate/states";
import { WhyCantIPost } from "./WhyCantIPost";

/** §8.4's body limit, mirrored so a refusal is immediate rather than a round trip. */
export const MAX_BODY = 4000;

export interface ComposerProps {
  myCaps: string;
  state: DegradedState;
  /** Seconds remaining under slow mode, when any. */
  slowModeRemaining?: number;
  channelName: string;
  onSend: (body: string) => void | Promise<void>;
}

export function Composer({
  myCaps,
  state,
  slowModeRemaining,
  channelName,
  onSend,
}: ComposerProps): JSX.Element {
  const [body, setBody] = useState("");
  const caps = Caps.parse(myCaps);

  if (!caps.has("CH_POST")) {
    return <WhyCantIPost myCaps={myCaps} required="CH_POST" />;
  }

  const terminal = state !== "connected" && !STATE_COPY[state].composerEnabled;
  const tooLong = body.length > MAX_BODY;
  const throttled = slowModeRemaining !== undefined && slowModeRemaining > 0;
  const canSend = body.trim().length > 0 && !tooLong && !throttled && !terminal;

  const submit = (): void => {
    if (!canSend) return;
    void onSend(body);
    setBody("");
  };

  return (
    <form
      className="h-composer"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <label className="h-visually-hidden" htmlFor="h-composer-input">
        Message {channelName}
      </label>
      <textarea
        id="h-composer-input"
        className="h-composer__input"
        value={body}
        rows={2}
        // Editable offline and under slow mode. Only a terminal state takes it away, and then
        // the pane has already been replaced anyway.
        disabled={terminal}
        placeholder={`Message ${channelName}`}
        aria-describedby="h-composer-help"
        onChange={(e) => setBody(e.target.value)}
        onKeyDown={(e) => {
          // Enter sends, Shift+Enter breaks the line. Both reachable by keyboard alone (§14).
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            submit();
          }
        }}
      />

      <div id="h-composer-help" className="h-composer__help">
        {state === "offline" && <span>{STATE_COPY.offline.detail}</span>}
        {throttled && (
          <span>
            {STATE_COPY.throttled.title}: {slowModeRemaining}s. {STATE_COPY.throttled.detail}
          </span>
        )}
        {tooLong && (
          <span role="alert">
            That&rsquo;s {body.length - MAX_BODY} characters too long.
          </span>
        )}
      </div>

      <button type="submit" className="h-composer__send" disabled={!canSend}>
        {/* The countdown lives on the send control, per §13.5's `throttled` row. */}
        {throttled ? `Send in ${slowModeRemaining}s` : "Send"}
      </button>
    </form>
  );
}
