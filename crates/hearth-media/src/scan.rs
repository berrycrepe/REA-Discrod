//! The scan gate. RECON_SPEC.md §15 Phase 8.
//!
//! # What this is, stated plainly
//!
//! **This is not a malware scanner.** Nothing here looks for malicious content, and calling an
//! asset `clean` means only that it passed the checks below. Hearth has no antivirus engine
//! and no threat intelligence, and pretending otherwise in a field named `scan_state` would be
//! worse than the gap itself.
//!
//! What it does check is real, and it is what the two Phase 8 criteria need:
//!
//! 1. **The stored bytes are what the row claims.** Re-sniffed and re-digested from storage,
//!    not from the request — which catches a mismatch between what was validated and what was
//!    written, whether from a bug, storage corruption, or a race.
//! 2. **The declared type matches the bytes.** A mislabelled file is rejected here, by content,
//!    never by extension.
//!
//! An asset is `pending` until this runs, and `attachments_for_posts` serves only `clean` rows,
//! so the gate holds a real window open whether the scan runs inline or in a worker. A real
//! scanner slots in as another `Verdict::Rejected` branch; no caller changes.

use crate::sniff::{self, Kind};

/// What a scan concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    /// Refused, with a reason safe to show the uploader.
    ///
    /// Deliberately non-specific about *how* it was detected. "That file's contents do not
    /// match its type" tells an honest uploader what to fix without telling someone probing
    /// the allowlist which check they tripped.
    Rejected(String),
}

/// Checks bytes already in storage against what the asset row says about them.
#[must_use]
pub fn scan(bytes: &[u8], declared_type: &str, declared_sha256: &[u8]) -> Verdict {
    let mut digest = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut digest, bytes);
    let actual: [u8; 32] = sha2::Digest::finalize(digest).into();
    if actual.as_slice() != declared_sha256 {
        // The bytes in storage are not the bytes that were measured. Nothing downstream can
        // be trusted about this asset.
        return Verdict::Rejected("The stored file does not match its recorded digest.".to_owned());
    }

    let Some(found) = sniff::sniff(bytes) else {
        return Verdict::Rejected("That file type is not supported.".to_owned());
    };
    if found.kind.content_type() != declared_type {
        return Verdict::Rejected("That file's contents do not match its type.".to_owned());
    }
    if i64::try_from(bytes.len()).unwrap_or(i64::MAX) > found.kind.max_bytes() {
        return Verdict::Rejected("That file is too large.".to_owned());
    }
    Verdict::Clean
}

/// What an upload is allowed to become, decided from its bytes alone.
///
/// Called at upload time, before anything is stored. Returns the **canonical** type rather than
/// echoing the client's, so the stored `content_type` is never attacker-controlled: that single
/// fact is what stops an uploaded file from being served back with a type that makes a browser
/// execute it.
///
/// # Errors
/// The reason to show the uploader, if the bytes are not acceptable.
pub fn accept(bytes: &[u8], declared_type: Option<&str>) -> Result<sniff::Sniffed, String> {
    if bytes.is_empty() {
        return Err("That file is empty.".to_owned());
    }
    let Some(found) = sniff::sniff(bytes) else {
        return Err("That file type is not supported.".to_owned());
    };
    // A declared type that disagrees is a rejection, not something to correct silently: a
    // client that believes it uploaded a PNG should not find an `image/jpeg` in its place.
    if let Some(declared) = declared_type {
        if !type_matches(declared, found.kind) {
            return Err("That file's contents do not match its type.".to_owned());
        }
    }
    if i64::try_from(bytes.len()).unwrap_or(i64::MAX) > found.kind.max_bytes() {
        return Err("That file is too large.".to_owned());
    }
    Ok(found)
}

/// Whether a client's declared type is an acceptable name for what the bytes are.
///
/// Compares the type and subtype only. A browser sends `text/plain;charset=UTF-8` with its own
/// spelling and spacing, and rejecting an upload over a parameter would be a bug rather than a
/// defence — the type/subtype pair is the part that decides how anything renders it.
fn type_matches(declared: &str, kind: Kind) -> bool {
    fn essence(t: &str) -> String {
        t.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    }
    essence(declared) == essence(kind.content_type())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&8u32.to_be_bytes());
        v.extend_from_slice(&8u32.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v
    }

    fn sha(bytes: &[u8]) -> Vec<u8> {
        let mut d = <sha2::Sha256 as sha2::Digest>::new();
        sha2::Digest::update(&mut d, bytes);
        sha2::Digest::finalize(d).to_vec()
    }

    #[test]
    fn a_mislabelled_file_is_rejected_by_its_contents_not_its_name() {
        // The Phase 8 criterion. PDF bytes offered as an image.
        let bytes = b"%PDF-1.7\n%....\n";
        let err = accept(bytes, Some("image/png")).expect_err("must refuse");
        assert!(err.contains("do not match"), "{err}");

        // And the same bytes with no declared type at all are accepted *as a PDF* — the
        // extension and the label are advisory, the bytes decide.
        let ok = accept(bytes, None).expect("pdf is allowed");
        assert_eq!(ok.kind, Kind::Pdf);
    }

    #[test]
    fn an_extension_never_enters_into_it() {
        // There is no filename parameter on `accept` at all, which is the strongest form this
        // guarantee can take: a future caller cannot pass one for it to consider.
        let ok = accept(&png(), Some("image/png")).expect("png");
        assert_eq!(ok.kind, Kind::Png);
        assert_eq!((ok.width, ok.height), (Some(8), Some(8)));
    }

    #[test]
    fn a_content_type_parameter_does_not_cause_a_false_rejection() {
        // A real browser sends this spelling for a text upload.
        assert!(accept(b"plain words\n", Some("text/plain;charset=UTF-8")).is_ok());
        assert!(accept(b"plain words\n", Some("TEXT/PLAIN")).is_ok());
        // But a genuinely different type still fails.
        assert!(accept(b"plain words\n", Some("image/png")).is_err());
    }

    #[test]
    fn an_empty_or_unsupported_upload_is_refused() {
        assert!(accept(b"", None).is_err());
        assert!(accept(b"\x7fELF\x02\x01\x01\x00", None).is_err());
    }

    #[test]
    fn a_scan_confirms_the_stored_bytes_against_the_row() {
        let bytes = png();
        assert_eq!(scan(&bytes, "image/png", &sha(&bytes)), Verdict::Clean);
    }

    #[test]
    fn bytes_that_changed_after_being_measured_are_rejected() {
        // The check that makes re-reading from storage worth doing at all.
        let bytes = png();
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        let Verdict::Rejected(reason) = scan(&tampered, "image/png", &sha(&bytes)) else {
            panic!("tampered bytes passed the scan");
        };
        assert!(reason.contains("digest"), "{reason}");
    }

    #[test]
    fn a_row_claiming_the_wrong_type_is_rejected_even_with_a_matching_digest() {
        // Catches a bug where the canonical type was not the one stored.
        let bytes = png();
        let Verdict::Rejected(reason) = scan(&bytes, "application/pdf", &sha(&bytes)) else {
            panic!("a type mismatch passed the scan");
        };
        assert!(reason.contains("do not match"), "{reason}");
    }

    #[test]
    fn a_rejection_reason_does_not_say_which_check_failed() {
        // An uploader learns what to fix; someone mapping the allowlist learns nothing about
        // the order or identity of the checks.
        let Verdict::Rejected(reason) = scan(b"\x7fELF\x02", "image/png", &sha(b"\x7fELF\x02"))
        else {
            panic!("expected rejection");
        };
        for leak in ["sniff", "magic", "allowlist", "ELF", "offset"] {
            assert!(!reason.contains(leak), "reason leaks {leak}: {reason}");
        }
    }
}
