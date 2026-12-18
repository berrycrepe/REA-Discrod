//! Upload and delivery handlers. RECON_SPEC.md §15 Phase 8.
//!
//! The flow, and why it is in this order:
//!
//! 1. `POST /v1/uploads` mints an asset id and a signed grant. **No row is written.** The
//!    grant *is* the reservation, so an upload that is never completed costs nothing and
//!    needs no cleanup — there is no half-created asset to sweep.
//! 2. `PUT /v1/uploads/{grant}` takes the bytes, sniffs them, writes the blob, then inserts
//!    the row. Blob first: the reverse order would leave a row claiming bytes that do not
//!    exist, which serves a confident 404 for something the database calls clean. This order
//!    can only leave an unreferenced blob, which is merely garbage.
//! 3. The scan runs and the asset becomes `clean` or `rejected`.
//! 4. `GET /v1/assets/{id}/bytes` serves it, authorized by a signed grant and re-checked
//!    against the channels the asset is reachable through.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hearth_domain::auth::token::MediaOp;
use hearth_domain::ids::{AccountId, AssetId};
use hearth_domain::{DomainError, ErrorCode};
use hearth_media::blob::{self, BlobError};
use hearth_media::scan::{self, Verdict};
use hearth_media::sniff;
use hearth_store::asset::{self, NewAsset, ScanState};

use crate::auth::Caller;
use crate::error::{ApiError, ApiResult};
use crate::media::dto::{AssetResponse, ReserveUploadRequest, ReserveUploadResponse};
use crate::state::AppState;

/// How long a client has to finish an upload.
///
/// Generous, because the deadline is on a transfer rather than on a decision: a large video on
/// a slow link is the ordinary case, and a grant that expires mid-upload loses the whole
/// transfer rather than one round trip.
const UPLOAD_TTL_MINUTES: i64 = 30;

/// How long a delivery URL stays valid.
///
/// Short, but not so short that a page which renders a dozen images has some of them expire
/// while the first ones load. A client re-fetches the post to get fresh URLs.
const FETCH_TTL_MINUTES: i64 = 15;

/// The largest body the upload route will read.
///
/// A ceiling above every per-kind cap, applied before sniffing, because sniffing requires
/// having the bytes. The per-kind cap in [`sniff::Kind::max_bytes`] is the real limit; this
/// only bounds what an unauthenticated-by-session route will buffer.
const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;

fn invalid(message: &str) -> ApiError {
    ApiError::new(DomainError::new(ErrorCode::ValidationFailed).with_message(message))
}

/// `POST /v1/uploads`
pub async fn reserve_upload(
    State(state): State<AppState>,
    caller: Caller,
    Json(req): Json<ReserveUploadRequest>,
) -> ApiResult<(StatusCode, Json<ReserveUploadResponse>)> {
    // The declared type is not trusted, but an obviously unsupported one can be refused now
    // rather than after a client uploads a hundred megabytes.
    if let Some(declared) = req.content_type.as_deref() {
        if declared.len() > 160 {
            return Err(invalid("That content type is not supported."));
        }
    }
    if let Some(name) = req.filename.as_deref() {
        if name.chars().count() > 200 {
            return Err(invalid("That filename is too long."));
        }
    }

    let asset_id = AssetId::new();
    let ttl = chrono::Duration::minutes(UPLOAD_TTL_MINUTES);
    let token = state
        .keys
        .issue_media_grant(
            &state.clock,
            caller.account_id,
            *asset_id.as_uuid(),
            MediaOp::Upload,
            ttl,
        )
        .map_err(|_| ApiError::code(ErrorCode::Internal))?;

    Ok((
        StatusCode::CREATED,
        Json(ReserveUploadResponse {
            asset_id: asset_id.to_string(),
            upload_url: format!("/v1/uploads/{token}"),
            expires_at: (state.clock.now() + ttl).to_rfc3339(),
            max_bytes: i64::try_from(MAX_UPLOAD_BYTES).unwrap_or(i64::MAX),
        }),
    ))
}

/// `PUT /v1/uploads/{grant}`
///
/// Takes no session. The grant in the path is the authorization, which is the whole point of a
/// presigned target: it names one asset, one operation and a deadline, and it cannot do
/// anything else — a media grant carries no `sid` and so cannot authorize an API request.
pub async fn upload(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<AssetResponse>)> {
    // The asset id is inside the token, so it is read by verifying rather than supplied
    // beside it. There is no request shape in which the id and the signature can disagree.
    let unverified =
        decode_media_subject(&token).ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let claims = state
        .keys
        .verifying_key()
        .map_err(|_| ApiError::code(ErrorCode::Internal))?
        .verify_media_grant(&token, &state.clock, MediaOp::Upload, unverified)
        .map_err(|_| ApiError::code(ErrorCode::NotFound))?;
    let asset_id = AssetId::from_uuid(claims.aid);
    let uploader = claims.sub;

    if body.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::code(ErrorCode::PayloadTooLarge));
    }

    let declared = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        // `application/octet-stream` is what a client sends when it has nothing to say, so
        // treating it as a claim would reject every such upload on a type mismatch.
        .filter(|v| !v.starts_with("application/octet-stream"));

    // The bytes decide. A rejection here happens *before* anything is stored, so a refused
    // upload leaves no asset row and no blob at all.
    let sniffed = scan::accept(&body, declared).map_err(|reason| invalid(&reason))?;

    let key = blob::key_for(*asset_id.as_uuid());
    let written = match state.blobs.put(&key, &body).await {
        Ok(w) => w,
        // A replayed grant. The asset already exists, so answer with it rather than failing:
        // §13.4's idempotency rule applies to a retried upload exactly as to a retried post.
        Err(BlobError::AlreadyWritten) => {
            let existing = asset::find_asset(&state.db, asset_id)
                .await?
                .ok_or_else(|| ApiError::code(ErrorCode::Conflict))?;
            return Ok((
                StatusCode::OK,
                Json(asset_response(&state, &existing, uploader)?),
            ));
        }
        Err(_) => return Err(ApiError::code(ErrorCode::Internal)),
    };

    let row = asset::create_asset(
        &state.db,
        &NewAsset {
            id: asset_id,
            storage_key: key.clone(),
            // Canonical, from the bytes — never the client's string. This is the single fact
            // that stops an upload from being served back with a type that makes a browser
            // execute it.
            content_type: sniffed.kind.content_type().to_owned(),
            byte_size: written.byte_size,
            sha256: written.sha256.to_vec(),
            uploader_id: uploader,
            width: sniffed.width,
            height: sniffed.height,
        },
    )
    .await;

    let row = match row {
        Ok(row) => row,
        Err(err) => {
            // The blob is written but the row is not, so nothing references those bytes.
            // Best-effort removal; a crash here still leaves only garbage, never a row
            // pointing at nothing.
            let _ = state.blobs.delete(&key).await;
            return Err(err.into());
        }
    };

    // The scan re-reads from storage rather than reusing `body`, which is the only way it can
    // detect a disagreement between what was validated and what was written.
    let stored = state
        .blobs
        .get(&key)
        .await
        .map_err(|_| ApiError::code(ErrorCode::Internal))?;
    let verdict = scan::scan(&stored, &row.content_type, &row.sha256);
    let (next, detail) = match &verdict {
        Verdict::Clean => (ScanState::Clean, None),
        Verdict::Rejected(reason) => (ScanState::Rejected, Some(reason.as_str())),
    };
    asset::set_scan_state(&state.db, asset_id, next, detail).await?;

    let row = asset::find_asset(&state.db, asset_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::Internal))?;
    let status = if next == ScanState::Rejected {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(asset_response(&state, &row, uploader)?)))
}

/// Reads the asset id out of an unverified token, only to pass it back to verification.
///
/// `verify_media_grant` checks the id against what the caller expects, which is the right shape
/// for every other call site — but this route has nothing to compare against until the token is
/// open. Reading the claim unverified and then handing it straight back means the signature
/// still gates everything: a forged token fails verification whatever its payload says.
fn decode_media_subject(token: &str) -> Option<uuid::Uuid> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    value.get("aid")?.as_str()?.parse().ok()
}

/// `GET /v1/assets/{id}`
pub async fn describe_asset(
    State(state): State<AppState>,
    caller: Caller,
    Path(asset_id): Path<uuid::Uuid>,
) -> ApiResult<Json<AssetResponse>> {
    let asset_id = AssetId::from_uuid(asset_id);
    let row = asset::find_asset(&state.db, asset_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    if !may_read(&state, &row, caller.account_id).await? {
        // §12.6: indistinguishable from an asset that does not exist.
        return Err(ApiError::code(ErrorCode::NotFound));
    }
    Ok(Json(asset_response(&state, &row, caller.account_id)?))
}

#[derive(Debug, serde::Deserialize)]
pub struct BytesParams {
    /// The signed delivery grant. Named `sig` because that is what it is to a client: an
    /// opaque signature it copies from `bytes_url`.
    pub sig: Option<String>,
}

/// `GET /v1/assets/{id}/bytes`
///
/// Authorized by the signed grant **and** re-checked against the asset's reachability. The
/// signature alone is not enough: access can be revoked between issuing a 15-minute URL and
/// its use, and a URL that outlives the access it was issued under is exactly the hole signed
/// URLs are blamed for.
pub async fn serve_asset(
    State(state): State<AppState>,
    Path(asset_id): Path<uuid::Uuid>,
    Query(params): Query<BytesParams>,
) -> ApiResult<Response> {
    let sig = params
        .sig
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    let claims = state
        .keys
        .verifying_key()
        .map_err(|_| ApiError::code(ErrorCode::Internal))?
        .verify_media_grant(&sig, &state.clock, MediaOp::Fetch, asset_id)
        .map_err(|_| ApiError::code(ErrorCode::NotFound))?;

    let asset_id = AssetId::from_uuid(asset_id);
    let row = asset::find_asset(&state.db, asset_id)
        .await?
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound))?;
    // Re-checked at read time, against the account the grant was issued to.
    if !may_read(&state, &row, claims.sub).await? {
        return Err(ApiError::code(ErrorCode::NotFound));
    }
    if row.scan_state != ScanState::Clean {
        return Err(ApiError::code(ErrorCode::NotFound));
    }

    let bytes = state
        .blobs
        .get(&row.storage_key)
        .await
        .map_err(|_| ApiError::code(ErrorCode::NotFound))?;

    let kind = sniff::sniff(&bytes).map(|s| s.kind);
    let inline = kind.is_some_and(sniff::Kind::inline_safe);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&row.content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    // Stops a browser from second-guessing the type we just determined from the bytes. Without
    // it, content sniffing in the browser can undo the whole point of sniffing on the server.
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(if inline { "inline" } else { "attachment" }),
    );
    // Private: a shared cache must not keep bytes fetched under one account's grant and
    // return them for another's request.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    // A strict policy on the response itself, so a document type that can carry script cannot
    // reach anything if a browser renders it anyway.
    headers.insert(
        header::HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok((headers, bytes).into_response())
}

/// Whether an account may see an asset at all.
///
/// Two paths: its uploader always may, and anyone who can view a channel the asset is attached
/// to may. An asset with no attachments is private to its uploader — otherwise an upload would
/// be a way to host arbitrary bytes for anyone holding the id.
async fn may_read(state: &AppState, row: &asset::AssetRow, who: AccountId) -> ApiResult<bool> {
    if row.uploader_id == Some(who) {
        return Ok(true);
    }
    let channels = asset::channels_carrying_asset(&state.db, row.id).await?;
    for channel_id in channels {
        if let Ok(access) = crate::access::channel_access(state, channel_id, who).await {
            if access.caps.contains(hearth_domain::caps::Caps::CH_VIEW) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Builds the wire shape, minting a delivery grant only for a clean asset.
pub fn asset_response(
    state: &AppState,
    row: &asset::AssetRow,
    viewer: AccountId,
) -> ApiResult<AssetResponse> {
    let bytes_url = if row.scan_state == ScanState::Clean {
        let token = state
            .keys
            .issue_media_grant(
                &state.clock,
                viewer,
                *row.id.as_uuid(),
                MediaOp::Fetch,
                chrono::Duration::minutes(FETCH_TTL_MINUTES),
            )
            .map_err(|_| ApiError::code(ErrorCode::Internal))?;
        Some(format!("/v1/assets/{}/bytes?sig={token}", row.id))
    } else {
        None
    };
    Ok(AssetResponse {
        asset_id: row.id.to_string(),
        content_type: row.content_type.clone(),
        byte_size: row.byte_size,
        sha256: hex::encode(&row.sha256),
        width: row.width,
        height: row.height,
        scan_state: row.scan_state.as_str().to_owned(),
        scan_detail: row.scan_detail.clone(),
        bytes_url,
        created_at: row.created_at.to_rfc3339(),
    })
}
