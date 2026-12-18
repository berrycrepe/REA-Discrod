//! Assets and attachments. RECON_SPEC.md §15 Phase 8.
//!
//! The rule this module exists to hold: **an attachment is invisible until its asset is
//! clean.** That gate is in the SQL of every read path here, not in a `filter` the callers are
//! each expected to remember — the same structural choice as Phase 7's visible-channel set,
//! and for the same reason. A gate applied after the rows come back is one forgotten call site
//! away from not existing.

use hearth_domain::ids::{AccountId, AssetId, PostId};
use hearth_domain::Timestamp;
use sqlx::{PgExecutor, Postgres, Row as _, Transaction};

use crate::StoreError;

/// Maps a unique-constraint loss to `Conflict`.
///
/// An asset id collision or a repeated attachment is an expected outcome — a replayed upload
/// grant, a retried request — not a fault to hide behind a 500.
fn as_conflict(err: sqlx::Error) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Conflict,
        _ => StoreError::Database(err),
    }
}

/// What the scan concluded about an asset's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanState {
    Pending,
    Clean,
    Rejected,
}

impl ScanState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Clean => "clean",
            Self::Rejected => "rejected",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "clean" => Some(Self::Clean),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AssetRow {
    pub id: AssetId,
    pub storage_key: String,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256: Vec<u8>,
    pub uploader_id: Option<AccountId>,
    pub scan_state: ScanState,
    pub scan_detail: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct NewAsset {
    pub id: AssetId,
    pub storage_key: String,
    pub content_type: String,
    pub byte_size: i64,
    pub sha256: Vec<u8>,
    pub uploader_id: AccountId,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

const COLUMNS_A: &str = "a.id, a.storage_key, a.content_type, a.byte_size, a.sha256, \
     a.uploader_id, a.scan_state::TEXT AS scan_state, a.scan_detail, a.width, a.height, \
     a.created_at";

fn to_asset(row: &sqlx::postgres::PgRow) -> Result<AssetRow, StoreError> {
    let raw: String = row.try_get("scan_state")?;
    Ok(AssetRow {
        id: AssetId::from_uuid(row.try_get("id")?),
        storage_key: row.try_get("storage_key")?,
        content_type: row.try_get("content_type")?,
        byte_size: row.try_get("byte_size")?,
        sha256: row.try_get("sha256")?,
        uploader_id: row
            .try_get::<Option<uuid::Uuid>, _>("uploader_id")?
            .map(AccountId::from_uuid),
        // An unrecognised state is a schema drift, not a missing row: failing closed as
        // `Rejected` would silently hide live attachments, so this is a hard error.
        scan_state: ScanState::parse(&raw).ok_or_else(|| {
            StoreError::Database(sqlx::Error::Decode(
                format!("unknown scan_state: {raw}").into(),
            ))
        })?,
        scan_detail: row.try_get("scan_detail")?,
        width: row.try_get("width")?,
        height: row.try_get("height")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Records an asset whose bytes are already stored.
///
/// Called **after** the blob is written, deliberately. The reverse order would leave a row
/// claiming bytes that do not exist, which serves a confident 404 for an asset the database
/// calls clean; this order leaves an unreferenced blob instead, which is merely garbage. No
/// sweep collects it yet — see §15 Phase 8.
pub async fn create_asset<'e, E>(executor: E, new: &NewAsset) -> Result<AssetRow, StoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(
        "INSERT INTO asset (id, storage_key, content_type, byte_size, sha256, uploader_id,
                            scan_state, width, height)
         VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7, $8)
         RETURNING id, storage_key, content_type, byte_size, sha256, uploader_id,
                   scan_state::TEXT AS scan_state, scan_detail, width, height, created_at",
    )
    .bind(new.id.as_uuid())
    .bind(&new.storage_key)
    .bind(&new.content_type)
    .bind(new.byte_size)
    .bind(&new.sha256)
    .bind(new.uploader_id.as_uuid())
    .bind(new.width)
    .bind(new.height)
    .fetch_one(executor)
    .await
    .map_err(as_conflict)?;
    to_asset(&row)
}

pub async fn find_asset<'e, E>(executor: E, id: AssetId) -> Result<Option<AssetRow>, StoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(&format!("SELECT {COLUMNS_A} FROM asset a WHERE a.id = $1"))
        .bind(id.as_uuid())
        .fetch_optional(executor)
        .await?;
    row.as_ref().map(to_asset).transpose()
}

/// Moves an asset to its post-scan state.
///
/// Takes the detail as `Option` and pairs it with the state because the schema's
/// `ck_asset_scan_detail` requires exactly that pairing — a rejection must carry a reason and a
/// clean asset must not keep a stale one. Passing them together makes the invalid combinations
/// unrepresentable at the call site rather than discovered at the database.
pub async fn set_scan_state<'e, E>(
    executor: E,
    id: AssetId,
    state: ScanState,
    detail: Option<&str>,
) -> Result<(), StoreError>
where
    E: PgExecutor<'e>,
{
    let detail = match state {
        ScanState::Rejected => Some(detail.unwrap_or("rejected")),
        // Clearing is required, not optional: the constraint refuses a non-rejected row that
        // still carries a reason, so a re-scan from rejected to clean must blank it.
        ScanState::Clean | ScanState::Pending => None,
    };
    let done =
        sqlx::query("UPDATE asset SET scan_state = $2::scan_state, scan_detail = $3 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(state.as_str())
            .bind(detail)
            .execute(executor)
            .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct AttachmentRow {
    pub id: uuid::Uuid,
    pub post_id: PostId,
    pub asset_id: AssetId,
    pub filename: String,
    pub content_type: String,
    pub byte_size: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub position: i16,
}

#[derive(Debug, Clone)]
pub struct NewAttachment {
    pub asset_id: AssetId,
    /// The uploader's own name for the file. Advisory: it never decides the content type and
    /// is not used to build a storage path.
    pub filename: String,
}

fn to_attachment(row: &sqlx::postgres::PgRow) -> Result<AttachmentRow, StoreError> {
    Ok(AttachmentRow {
        id: row.try_get("id")?,
        post_id: PostId::from_uuid(row.try_get("post_id")?),
        asset_id: AssetId::from_uuid(row.try_get("asset_id")?),
        filename: row.try_get("filename")?,
        content_type: row.try_get("content_type")?,
        byte_size: row.try_get("byte_size")?,
        width: row.try_get("width")?,
        height: row.try_get("height")?,
        position: row.try_get("position")?,
    })
}

/// Attaches assets to a post, in the given order.
///
/// Takes a transaction because it must commit with the post itself: a post that mentions
/// attachments in its body and has none is a visible defect, and so is an attachment row
/// pointing at a post that was rolled back.
///
/// The content type, size and dimensions are copied **from the asset row**, never from the
/// request. The filename is the one field the client gets to choose, and it is stored as a
/// label only.
pub async fn attach(
    tx: &mut Transaction<'_, Postgres>,
    post_id: PostId,
    uploader: AccountId,
    items: &[NewAttachment],
) -> Result<Vec<AttachmentRow>, StoreError> {
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let position = i16::try_from(index).unwrap_or(i16::MAX);
        let row = sqlx::query(
            "INSERT INTO attachment (id, post_id, asset_id, filename, content_type, byte_size,
                                     width, height, position)
             SELECT $1, $2, a.id, $4, a.content_type, a.byte_size, a.width, a.height, $5
               FROM asset a
              WHERE a.id = $3 AND a.uploader_id = $6 AND a.scan_state <> 'rejected'
             RETURNING id, post_id, asset_id, filename, content_type, byte_size,
                       width, height, position",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(post_id.as_uuid())
        .bind(item.asset_id.as_uuid())
        .bind(&item.filename)
        .bind(position)
        .bind(uploader.as_uuid())
        .fetch_optional(&mut **tx)
        .await
        .map_err(as_conflict)?;
        // `INSERT ... SELECT` writes no row when the guard fails, which is how "not your
        // asset", "no such asset" and "already rejected" all arrive here. They are collapsed
        // deliberately: distinguishing them would tell a caller whether an asset id they do
        // not own exists.
        let row = row.ok_or(StoreError::NotFound)?;
        out.push(to_attachment(&row)?);
    }
    Ok(out)
}

/// The attachments of several posts, **clean assets only**.
///
/// The `scan_state = 'clean'` predicate is the Phase 8 gate. It is here, in the one function
/// every read path goes through, rather than in each caller.
pub async fn attachments_for_posts<'e, E>(
    executor: E,
    post_ids: &[PostId],
) -> Result<Vec<AttachmentRow>, StoreError>
where
    E: PgExecutor<'e>,
{
    if post_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<uuid::Uuid> = post_ids.iter().map(|p| *p.as_uuid()).collect();
    let rows = sqlx::query(
        "SELECT t.id, t.post_id, t.asset_id, t.filename, t.content_type, t.byte_size,
                t.width, t.height, t.position
           FROM attachment t
           JOIN asset a ON a.id = t.asset_id
          WHERE t.post_id = ANY($1) AND a.scan_state = 'clean'
          ORDER BY t.post_id, t.position",
    )
    .bind(&ids)
    .fetch_all(executor)
    .await?;
    rows.iter().map(to_attachment).collect()
}

/// Whether an asset's bytes may be served, and under what name.
///
/// Returns the asset only when it is clean *and* either the requester uploaded it or it is
/// attached to a post. An asset that was uploaded and never attached is readable by its
/// uploader alone — otherwise an upload would be a way to host arbitrary bytes for anyone
/// holding the id.
pub async fn servable_asset<'e, E>(
    executor: E,
    id: AssetId,
    requester: AccountId,
) -> Result<Option<AssetRow>, StoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        "SELECT {COLUMNS_A} FROM asset a
          WHERE a.id = $1 AND a.scan_state = 'clean'
            AND (a.uploader_id = $2 OR EXISTS (SELECT 1 FROM attachment t WHERE t.asset_id = a.id))"
    ))
    .bind(id.as_uuid())
    .bind(requester.as_uuid())
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(to_asset).transpose()
}

/// The channels a given asset is reachable through, for the access check on delivery.
///
/// Delivery authorization cannot be answered by the asset row alone: an asset becomes readable
/// to a space's members because it is attached to a post in one of its rooms, so the question
/// is which channels carry it. The caller resolves those against its own capability set.
pub async fn channels_carrying_asset<'e, E>(
    executor: E,
    id: AssetId,
) -> Result<Vec<hearth_domain::ids::ChannelId>, StoreError>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query(
        "SELECT DISTINCT p.channel_id
           FROM attachment t
           JOIN post p ON p.id = t.post_id
          WHERE t.asset_id = $1 AND p.deleted_at IS NULL",
    )
    .bind(id.as_uuid())
    .fetch_all(executor)
    .await?;
    rows.iter()
        .map(|r| {
            r.try_get("channel_id")
                .map(hearth_domain::ids::ChannelId::from_uuid)
                .map_err(StoreError::from)
        })
        .collect()
}

/// Assets stuck in `pending`, oldest first — what a scan worker would claim.
pub async fn pending_assets<'e, E>(executor: E, limit: i64) -> Result<Vec<AssetRow>, StoreError>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS_A} FROM asset a
          WHERE a.scan_state = 'pending' ORDER BY a.created_at LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(executor)
    .await?;
    rows.iter().map(to_asset).collect()
}
