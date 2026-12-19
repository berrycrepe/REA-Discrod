/**
 * The capability explainer. RECON_SPEC.md §12.7 and §14's third planned departure.
 *
 * §14 calls for "the capability trace from §12.7 surfaced as a user-facing 'why can't I post
 * here?' explainer". The documented precedent has a "View Server As Role" preview, but that
 * shows which channels appear, never which grant decided it, and being role-based it cannot
 * reflect member-specific overwrites — the tier that decides the hardest cases. So this names
 * the missing capability rather than previewing an outcome.
 *
 * It reports only what the viewer may already know: which capability they lack. It never names
 * the role or grant that removed it, because §12.6 forbids disclosing configuration to someone
 * without `GRANT_MANAGE`.
 */
import { Caps, type CapName } from "../api/caps";

/** Plain-language names. §14: copy written from scratch, no string lifted from any product. */
const NEEDED: Partial<Record<CapName, string>> = {
  CH_VIEW: "see this channel",
  CH_HISTORY: "read earlier messages here",
  CH_POST: "send messages here",
  CH_ATTACH: "attach files here",
  CH_THREAD_CREATE: "start a thread here",
  CH_MARK_ADD: "react with a new emoji here",
  CH_PIN: "pin messages here",
  CH_MENTION_BROADCAST: "notify everyone here",
};

export interface WhyCantIPostProps {
  /** The viewer's effective capabilities in this channel, as sent by the API. */
  myCaps: string;
  /** What the blocked action needs. */
  required: CapName;
}

export function WhyCantIPost({ myCaps, required }: WhyCantIPostProps): JSX.Element | null {
  const caps = Caps.parse(myCaps);
  if (caps.has(required)) return null;

  const what = NEEDED[required] ?? "do that here";

  return (
    <div className="h-why" role="note">
      <p>
        You can&rsquo;t {what}. Someone who manages this space&rsquo;s permissions can change
        that.
      </p>
      {/* Deliberately not "your role Foo denies CH_POST": naming the grant would disclose the
          space's configuration to someone who cannot see it (§12.6). */}
    </div>
  );
}
