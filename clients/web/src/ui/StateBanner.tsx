/**
 * Renders a degraded state. RECON_SPEC.md §13.5.
 *
 * One component for the whole table, so §13.5's invariants hold for every state rather than
 * for the ones somebody remembered: **never a blank pane, never a raw error code, never a
 * silent stall**. A state added to `STATE_COPY` renders here without further work, and
 * `states.test.tsx` fails if one ever renders nothing.
 */
import { STATE_COPY, type DegradedState } from "../gate/states";

/**
 * A glyph per state, so meaning is never carried by colour alone (§14).
 *
 * Text characters rather than an icon font: the icon set and its licence are still to be
 * recorded in `THIRD_PARTY.md`, and shipping an unlicensed set to satisfy a placeholder would
 * be the wrong trade. Each is `aria-hidden` because the words beside it already say it.
 */
const GLYPH: Record<Exclude<DegradedState, "connected">, string> = {
  connecting: "◌",
  offline: "⚡",
  resyncing: "↻",
  history_gap: "⋯",
  throttled: "◴",
  send_failed: "!",
  access_lost: "⊘",
  superseded: "⇄",
  update_required: "↑",
};

export interface StateBannerProps {
  state: DegradedState;
  /** Shown after three tries, per §13.5's `connecting` row. */
  attempt?: number;
  /** Invoked by the state's own action, where it has one. */
  onAction?: () => void;
}

export function StateBanner({ state, attempt, onAction }: StateBannerProps): JSX.Element | null {
  if (state === "connected") return null;
  const copy = STATE_COPY[state];

  const blocking = copy.presentation === "blocking" || copy.presentation === "replaces_pane";

  return (
    <div
      className={`h-state h-state--${copy.presentation}`}
      data-state={state}
      // `alert` for states that take the pane, `status` for the quieter ones: a polite live
      // region for a reconnect, an assertive one for something that has stopped the app.
      role={blocking ? "alert" : "status"}
      aria-live={blocking ? "assertive" : "polite"}
    >
      <span className="h-state__glyph" aria-hidden="true">
        {GLYPH[state]}
      </span>
      <div className="h-state__text">
        <strong className="h-state__title">{copy.title}</strong>
        {copy.detail !== undefined && <span className="h-state__detail"> {copy.detail}</span>}
        {/* §13.5's `connecting` row: the attempt count appears only after three tries, so a
            single slow connection does not look like a failure. */}
        {attempt !== undefined && attempt >= 3 && (
          <span className="h-state__attempt"> Attempt {attempt}.</span>
        )}
      </div>
      {copy.action !== undefined && (
        <button type="button" className="h-state__action" onClick={onAction}>
          {copy.action}
        </button>
      )}
    </div>
  );
}
