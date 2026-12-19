/**
 * Wire types, hand-written from the Rust DTOs.
 *
 * **These are not generated.** §16 Q6 said the client would be generated from the `utoipa`
 * OpenAPI schema; that turned out to be wrong. `utoipa` is a dependency and about 32 DTOs
 * carry `ToSchema`, but there are **no** `#[utoipa::path]` annotations, no `OpenApi` document
 * struct, and nothing serving a spec — so there is no schema to generate from. Producing one
 * means annotating roughly sixty handlers, which is API-documentation work rather than client
 * work, and it is recorded as a follow-up instead of smuggled into this phase.
 *
 * So only the endpoints this client actually uses are typed, which is a far smaller surface
 * than the whole API. Where a type mirrors something the server computes rather than merely
 * echoes — the capability bitset — there is a drift test (`caps.drift.test.ts`). For plain
 * data shapes there is not, and a field renamed on the server would surface as `undefined`
 * here; that is the honest cost of this choice.
 */

/** The error envelope every failure uses (`hearth-proto::envelope`). */
export interface ErrorBody {
  /** Stable machine string. Branch on this, never on `message`. */
  code: string;
  /** End-user text. Already written for display. */
  message: string;
  detail?: Record<string, unknown>;
  trace_id?: string;
}

export interface ErrorEnvelope {
  error: ErrorBody;
}

export interface SpaceResponse {
  id: string;
  name: string;
  slug: string | null;
  owner_id: string;
  gate: string;
  created_at: string;
  /** The caller's capabilities, as a decimal bitset string. Decode with `Caps.parse`. */
  my_caps: string;
}

export interface ChannelResponse {
  id: string;
  kind: "room" | "thread" | "chat";
  space_id: string | null;
  shelf_id: string | null;
  name: string | null;
  topic: string | null;
  slow_mode_secs: number;
  position: number | null;
  /** Highest post `seq`; 0 when empty. A client resumes from here. */
  seq_head: number;
}

export interface ReplyPreview {
  post_id: string;
  /** False when the quoted post is deleted or in a channel this reader cannot see. */
  available: boolean;
  author_id?: string;
  body?: string;
}

export interface AttachmentResponse {
  asset_id: string;
  name: string;
  content_type: string;
  byte_size: number;
  width?: number | null;
  height?: number | null;
}

export interface PostResponse {
  id: string;
  channel_id: string;
  seq: number;
  author_id: string | null;
  kind: string;
  /** `null` for a deleted post: the row survives as a tombstone so `seq` stays dense. */
  body: string | null;
  reply_to_id: string | null;
  reply_pings: boolean;
  reply_preview?: ReplyPreview;
  attachments?: AttachmentResponse[];
  created_at: string;
  edited_at: string | null;
  deleted_at: string | null;
}

export interface PostPage {
  posts: PostResponse[];
}

export interface AuthResponse {
  account_id: string;
  access_token: string;
  refresh_token: string;
}
