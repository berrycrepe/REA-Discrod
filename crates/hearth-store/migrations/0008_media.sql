-- Phase 8: media. RECON_SPEC.md §15 Phase 8.
--
-- 0001 declared `asset` early because `profile` and `space` reference it. What it could not
-- know was what the upload path would need to record, which is what this adds.

-- Dimensions belong on the asset, not only on the attachment.
--
-- They are read at upload time, from the file's own header, which happens *before* any
-- attachment exists — an asset can be uploaded and never attached, or attached to several
-- posts. 0001 put width/height on `attachment` alone, which would mean either re-reading the
-- bytes per attachment or copying values the asset already knows.
ALTER TABLE asset ADD COLUMN width  INTEGER CHECK (width  IS NULL OR width  > 0);
ALTER TABLE asset ADD COLUMN height INTEGER CHECK (height IS NULL OR height > 0);

-- Why an asset was rejected, in terms we are willing to show its uploader.
--
-- Nullable rather than empty-string-default: "no detail" and "detail not yet set" are
-- different states, and Phase 6 is a standing reminder that a DEFAULT survives dropping
-- NOT NULL.
ALTER TABLE asset ADD COLUMN scan_detail TEXT
    CHECK (scan_detail IS NULL OR length(scan_detail) <= 200);

-- A rejected asset must say why; a clean one must not carry a rejection reason.
--
-- Without this, a rejection with no detail renders as a blank error to the uploader, and a
-- stale detail left over from a re-scan would contradict the state beside it.
ALTER TABLE asset ADD CONSTRAINT ck_asset_scan_detail CHECK (
    (scan_state = 'rejected' AND scan_detail IS NOT NULL)
    OR (scan_state <> 'rejected' AND scan_detail IS NULL)
);

-- The digest, for finding duplicates and for verifying stored bytes against the row.
--
-- Not unique: two accounts uploading the same file get two assets, because they have
-- different uploaders and may have different visibility, and collapsing them would make one
-- account's deletion affect the other's post.
CREATE INDEX ix_asset_sha256 ON asset(sha256);

-- Serving an attachment needs its asset's type, size and scan state in one hop.
CREATE INDEX ix_attachment_asset ON attachment(asset_id);

-- An asset uploaded and never attached is garbage after a while. Indexed so a future sweep
-- can find candidates without scanning the table; no sweep exists yet, and nothing here
-- deletes anything.
CREATE INDEX ix_asset_unattached ON asset(created_at)
    WHERE scan_state <> 'rejected';
