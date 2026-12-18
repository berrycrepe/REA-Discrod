//! Media wire types. RECON_SPEC.md §10.1.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Deserialize, ToSchema)]
pub struct ReserveUploadRequest {
    /// The client's own name for the file. Advisory only: it never decides the content type
    /// and never becomes part of a storage path.
    pub filename: Option<String>,
    /// What the client believes it is uploading. Checked against the bytes and **rejected** on
    /// disagreement rather than corrected, so a client that thinks it sent a PNG never finds
    /// something else stored under its name.
    pub content_type: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReserveUploadResponse {
    pub asset_id: String,
    /// Where to PUT the bytes. Relative to this API's base, because the filesystem backend
    /// serves them itself; an object-store backend would return an absolute URL on its own
    /// host and nothing else about this shape would change.
    pub upload_url: String,
    pub expires_at: String,
    /// The largest upload that can succeed, so a client can refuse locally instead of sending
    /// megabytes to be rejected. The real cap is enforced server-side per sniffed kind.
    pub max_bytes: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AssetResponse {
    pub asset_id: String,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// `pending`, `clean` or `rejected`.
    pub scan_state: String,
    /// Why it was rejected, when it was. Absent otherwise.
    pub scan_detail: Option<String>,
    /// A short-lived signed URL for the bytes. Absent until the asset is clean — there is
    /// nothing to hand out for an asset that may yet be refused.
    pub bytes_url: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AttachmentResponse {
    pub id: String,
    pub asset_id: String,
    pub filename: String,
    pub content_type: String,
    pub byte_size: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub position: i16,
}
