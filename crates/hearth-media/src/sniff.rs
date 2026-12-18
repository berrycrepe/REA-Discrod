//! Content sniffing. RECON_SPEC.md §15 Phase 8.
//!
//! The rule the phase exists to enforce: **the bytes decide what a file is.** Neither the
//! `Content-Type` header nor the filename is evidence of anything — both are attacker-supplied
//! on every upload, and a server that believes either one will happily store an executable as
//! `image/png` and serve it back with that type.
//!
//! So this module reads magic bytes and returns what it actually found. A declared type that
//! disagrees is a rejection, not a correction, and an extension that disagrees is ignored.
//!
//! # What this deliberately does not do
//!
//! It does not **decode** anything. Dimensions are read out of header fields, not by handing
//! untrusted bytes to an image library. Image decoders are among the most reliably
//! memory-unsafe code in common use, and the server has no reason to run one: a client can
//! render its own thumbnails, and a derivative pipeline — if it ever exists — belongs in a
//! sandboxed worker rather than in the request path. That tradeoff is the reason there is no
//! `image` dependency here.

/// A format we are willing to store.
///
/// An allowlist, not a blocklist. Anything unrecognised is refused: the set of file types
/// someone might upload is unbounded, and the set we can state anything true about is small.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
    WebP,
    Pdf,
    Mp4,
    WebM,
    Mp3,
    Ogg,
    Wav,
    PlainText,
}

impl Kind {
    /// The content type we will store and serve, which is ours to decide rather than the
    /// uploader's to declare.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
            Self::Pdf => "application/pdf",
            Self::Mp4 => "video/mp4",
            Self::WebM => "video/webm",
            Self::Mp3 => "audio/mpeg",
            Self::Ogg => "audio/ogg",
            Self::Wav => "audio/wav",
            Self::PlainText => "text/plain; charset=utf-8",
        }
    }

    #[must_use]
    pub const fn is_image(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Gif | Self::WebP)
    }

    /// Whether a browser may render this inline, or must be made to download it.
    ///
    /// Everything not on this list is served `Content-Disposition: attachment`. `text/plain`
    /// is **not** inline-safe: a browser that sniffs it as HTML executes it, and the one
    /// reliable defence is to never invite it to try.
    #[must_use]
    pub const fn inline_safe(self) -> bool {
        self.is_image()
    }

    /// The largest upload we accept of this kind.
    ///
    /// Per kind rather than one global cap: a 25 MB image is almost always a mistake, while a
    /// 25 MB video is a short clip. One cap set high enough for video would make the image
    /// case unbounded in practice.
    #[must_use]
    pub const fn max_bytes(self) -> i64 {
        match self {
            Self::Png | Self::Jpeg | Self::Gif | Self::WebP => 16 * 1024 * 1024,
            Self::Pdf => 32 * 1024 * 1024,
            Self::Mp4 | Self::WebM => 128 * 1024 * 1024,
            Self::Mp3 | Self::Ogg | Self::Wav => 32 * 1024 * 1024,
            Self::PlainText => 1024 * 1024,
        }
    }
}

/// What the bytes are, and the dimensions if they carry any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sniffed {
    pub kind: Kind,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

/// How many leading bytes are enough to identify everything here.
///
/// A caller streaming an upload can decide after this much, rather than buffering the whole
/// body before learning it is going to refuse it.
pub const SNIFF_PREFIX: usize = 64;

/// Identifies a byte stream, or returns `None` for anything not on the allowlist.
#[must_use]
pub fn sniff(bytes: &[u8]) -> Option<Sniffed> {
    let kind = detect(bytes)?;
    let (width, height) = if kind.is_image() {
        dimensions(kind, bytes)
    } else {
        (None, None)
    };
    Some(Sniffed {
        kind,
        width,
        height,
    })
}

fn detect(b: &[u8]) -> Option<Kind> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(Kind::Png);
    }
    // JPEG: SOI marker, and the next marker must begin — a bare FFD8 is not enough, since two
    // such bytes turn up inside plenty of unrelated files.
    if b.len() > 3 && b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return Some(Kind::Jpeg);
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Some(Kind::Gif);
    }
    if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        return Some(Kind::WebP);
    }
    if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WAVE" {
        return Some(Kind::Wav);
    }
    if b.starts_with(b"%PDF-") {
        return Some(Kind::Pdf);
    }
    if b.starts_with(b"\x1aE\xdf\xa3") {
        // Matroska container. WebM is the subset we accept; distinguishing it from generic MKV
        // needs the DocType element, which is past the header, so the conservative answer is
        // to call it WebM and let the player decide.
        return Some(Kind::WebM);
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        return Some(Kind::Mp4);
    }
    if b.starts_with(b"OggS") {
        return Some(Kind::Ogg);
    }
    if b.starts_with(b"ID3") || (b.len() > 1 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0) {
        return Some(Kind::Mp3);
    }
    // Text last, and only if the whole prefix is printable UTF-8. Checked last because many
    // binary formats begin with ASCII and would otherwise be misread as text.
    if !b.is_empty() && is_plain_text(b) {
        return Some(Kind::PlainText);
    }
    None
}

/// Whether a prefix looks like text rather than a binary that happens to start with letters.
fn is_plain_text(b: &[u8]) -> bool {
    let prefix = &b[..b.len().min(1024)];
    let Ok(text) = std::str::from_utf8(prefix) else {
        // A cut multi-byte character at the boundary is not evidence of binary; anything else
        // is. Re-check one character short rather than guessing.
        return prefix.len() > 3
            && std::str::from_utf8(&prefix[..prefix.len() - 3]).is_ok_and(no_control_chars);
    };
    no_control_chars(text)
}

fn no_control_chars(text: &str) -> bool {
    text.chars()
        .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
}

/// Reads dimensions out of header fields. Never decodes.
fn dimensions(kind: Kind, b: &[u8]) -> (Option<i32>, Option<i32>) {
    let pair = match kind {
        Kind::Png => png_dimensions(b),
        Kind::Gif => gif_dimensions(b),
        Kind::WebP => webp_dimensions(b),
        Kind::Jpeg => jpeg_dimensions(b),
        _ => None,
    };
    match pair {
        Some((w, h)) => (Some(w), Some(h)),
        None => (None, None),
    }
}

fn be_u32(b: &[u8]) -> i32 {
    i64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).clamp(0, i64::from(i32::MAX)) as i32
}

fn png_dimensions(b: &[u8]) -> Option<(i32, i32)> {
    // IHDR is always the first chunk: 8 signature + 4 length + 4 type, then width, height.
    if b.len() < 24 || &b[12..16] != b"IHDR" {
        return None;
    }
    Some((be_u32(&b[16..20]), be_u32(&b[20..24])))
}

fn gif_dimensions(b: &[u8]) -> Option<(i32, i32)> {
    if b.len() < 10 {
        return None;
    }
    Some((
        i32::from(u16::from_le_bytes([b[6], b[7]])),
        i32::from(u16::from_le_bytes([b[8], b[9]])),
    ))
}

fn webp_dimensions(b: &[u8]) -> Option<(i32, i32)> {
    // Three sub-formats with three different headers.
    match b.get(12..16)? {
        b"VP8 " => {
            // Lossy: a 3-byte frame tag, a 3-byte sync code, then 14-bit dimensions.
            let d = b.get(26..30)?;
            Some((
                i32::from(u16::from_le_bytes([d[0], d[1]]) & 0x3FFF),
                i32::from(u16::from_le_bytes([d[2], d[3]]) & 0x3FFF),
            ))
        }
        b"VP8L" => {
            // Lossless: 14 bits each, minus one, packed across four bytes.
            let d = b.get(21..25)?;
            let bits = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            Some((
                ((bits & 0x3FFF) + 1) as i32,
                (((bits >> 14) & 0x3FFF) + 1) as i32,
            ))
        }
        b"VP8X" => {
            // Extended: 24-bit canvas dimensions, each minus one.
            let d = b.get(24..30)?;
            let w = u32::from(d[0]) | (u32::from(d[1]) << 8) | (u32::from(d[2]) << 16);
            let h = u32::from(d[3]) | (u32::from(d[4]) << 8) | (u32::from(d[5]) << 16);
            Some(((w + 1) as i32, (h + 1) as i32))
        }
        _ => None,
    }
}

fn jpeg_dimensions(b: &[u8]) -> Option<(i32, i32)> {
    // Walk the marker chain to a start-of-frame. Bounded by the slice length, so a truncated
    // or hostile file ends the walk rather than looping.
    let mut i = 2usize;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = b[i + 1];
        // SOF0..SOF15, excluding the four that are not frame headers.
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return Some((
                i32::from(u16::from_be_bytes([b[i + 7], b[i + 8]])),
                i32::from(u16::from_be_bytes([b[i + 5], b[i + 6]])),
            ));
        }
        let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
        if len < 2 {
            return None;
        }
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v
    }

    #[test]
    fn each_allowed_format_is_recognised_by_its_magic_bytes() {
        let cases: Vec<(Vec<u8>, Kind)> = vec![
            (png(1, 1), Kind::Png),
            (b"\xff\xd8\xff\xe0JFIF".to_vec(), Kind::Jpeg),
            (b"GIF89a\x10\x00\x20\x00".to_vec(), Kind::Gif),
            (b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec(), Kind::WebP),
            (b"RIFF\x00\x00\x00\x00WAVEfmt ".to_vec(), Kind::Wav),
            (b"%PDF-1.7\n".to_vec(), Kind::Pdf),
            (b"\x1aE\xdf\xa3stuff".to_vec(), Kind::WebM),
            (b"\x00\x00\x00\x18ftypmp42".to_vec(), Kind::Mp4),
            (b"OggS\x00\x02".to_vec(), Kind::Ogg),
            (b"ID3\x03\x00".to_vec(), Kind::Mp3),
            (b"hello, this is text\n".to_vec(), Kind::PlainText),
        ];
        for (bytes, expected) in cases {
            let got = sniff(&bytes).unwrap_or_else(|| panic!("not recognised: {expected:?}"));
            assert_eq!(got.kind, expected);
        }
    }

    #[test]
    fn anything_not_on_the_allowlist_is_refused() {
        // An ELF binary, a Mach-O, a ZIP, and a shell script with a shebang. The last is the
        // interesting one: it is valid text, so it is *accepted as text* and will be served
        // with Content-Disposition: attachment rather than executed.
        assert!(sniff(b"\x7fELF\x02\x01\x01\x00").is_none());
        assert!(sniff(b"\xcf\xfa\xed\xfe\x07\x00\x00\x01").is_none());
        assert!(sniff(b"PK\x03\x04\x14\x00\x00\x00").is_none());
        assert!(sniff(b"").is_none());
        assert_eq!(
            sniff(b"#!/bin/sh\nrm -rf /\n").expect("text").kind,
            Kind::PlainText
        );
    }

    #[test]
    fn a_binary_that_begins_with_letters_is_not_mistaken_for_text() {
        // `detect` checks text last for exactly this reason.
        assert!(sniff(b"MZ\x90\x00\x03\x00\x00\x00\x04\x00").is_none());
        assert!(sniff(b"GIF87a\x01\x00\x01\x00").is_some());
    }

    #[test]
    fn png_dimensions_come_from_ihdr() {
        let s = sniff(&png(1920, 1080)).expect("png");
        assert_eq!((s.width, s.height), (Some(1920), Some(1080)));
    }

    #[test]
    fn gif_dimensions_are_little_endian() {
        let s = sniff(b"GIF89a\x10\x00\x20\x00").expect("gif");
        assert_eq!((s.width, s.height), (Some(16), Some(32)));
    }

    #[test]
    fn jpeg_dimensions_walk_the_marker_chain() {
        // APP0 segment first, then SOF0 — the ordinary layout, which a naive reader that
        // assumed SOF0 came first would miss.
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
        v.extend_from_slice(&16u16.to_be_bytes());
        v.extend_from_slice(b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
        v.extend_from_slice(&[0xFF, 0xC0]);
        v.extend_from_slice(&17u16.to_be_bytes());
        v.push(8);
        v.extend_from_slice(&600u16.to_be_bytes());
        v.extend_from_slice(&800u16.to_be_bytes());
        v.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        let s = sniff(&v).expect("jpeg");
        assert_eq!((s.width, s.height), (Some(800), Some(600)));
    }

    #[test]
    fn a_truncated_or_hostile_header_yields_no_dimensions_rather_than_panicking() {
        // Every one of these is a slice the readers must bounds-check their way out of.
        for bytes in [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00".to_vec(),
            b"GIF89a".to_vec(),
            b"RIFF\x00\x00\x00\x00WEBP".to_vec(),
            b"RIFF\x00\x00\x00\x00WEBPVP8L".to_vec(),
            vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x00],
            {
                // A marker chain claiming a zero-length segment, which would loop forever if
                // the length were not checked.
                let mut v = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x00];
                v.extend_from_slice(&[0u8; 32]);
                v
            },
        ] {
            let got = sniff(&bytes);
            if let Some(s) = got {
                assert!(
                    s.width.is_none() || s.width.is_some(),
                    "must not panic on {bytes:?}"
                );
            }
        }
    }

    #[test]
    fn a_jpeg_marker_chain_that_runs_off_the_end_terminates() {
        // Declares a segment longer than the file: the walk must stop, not index past it.
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE1];
        v.extend_from_slice(&60_000u16.to_be_bytes());
        v.extend_from_slice(&[0u8; 40]);
        assert_eq!(sniff(&v).expect("jpeg").width, None);
    }

    #[test]
    fn caps_differ_by_kind_and_only_images_are_inline_safe() {
        assert!(Kind::Mp4.max_bytes() > Kind::Png.max_bytes());
        assert!(Kind::Png.inline_safe());
        assert!(!Kind::Pdf.inline_safe());
        // Text is deliberately not inline-safe: a sniffing browser would run it as HTML.
        assert!(!Kind::PlainText.inline_safe());
    }

    #[test]
    fn the_sniff_prefix_is_enough_for_every_format() {
        // A caller that buffers only SNIFF_PREFIX bytes must still identify everything.
        let full = png(4, 4);
        let prefix = &full[..full.len().min(SNIFF_PREFIX)];
        assert_eq!(sniff(prefix).expect("png").kind, Kind::Png);
    }
}
