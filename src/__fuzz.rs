use serde_json::Value;

/// Run every `*Enc` decoder against a JSON value, both as the JSON shape
/// path and as the bplist-via-base64 path. The fuzz harness handles the
/// base64 wrapping itself; this function takes the prepared `Value`.
pub fn enc_decoders(fields: &Value) {
    use crate::icloud::photos::enc;
    let _ = enc::decode_string(fields, "captionEnc");
    let _ = enc::decode_string(fields, "extendedDescEnc");
    let _ = enc::decode_keywords(fields);
    let _ = enc::decode_location(fields, "locationEnc");
    let _ = enc::decode_location(fields, "locationV2Enc");
    let _ = enc::decode_location_with_fallback(fields);
}

/// Run the path-component sanitizers over an arbitrary `&str`. Splits
/// the input on the first NUL into (template, album) so the fuzzer can
/// reach the `{album}` substitution path. Asserts that a cleaned name is one
/// path component that fits a filename, that a folder name holds no `..`, and
/// that an album name adds no path separator to its template.
pub fn paths_sanitization(s: &str) {
    use crate::download::paths;
    let assert_component = |name: &str| {
        assert!(!name.is_empty() && name.len() <= 255, "{s:?}: {name:?}");
        assert!(
            !name.contains(|c: char| matches!(c, '/' | '\\') || c.is_control()),
            "{s:?}: {name:?}"
        );
    };
    assert_component(&paths::clean_filename(s));
    let folder = paths::sanitize_path_component(s);
    assert_component(&folder);
    assert!(folder != "." && !folder.contains(".."), "{s:?}: {folder:?}");
    assert!(s.contains(paths::strip_python_wrapper(s)), "{s:?}");
    assert!(paths::remove_unicode_chars(s).is_ascii(), "{s:?}");

    let (template, album) = match s.split_once('\0') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let expanded = paths::expand_named_token(template, paths::TOKEN_ALBUM, album);
    let separators = |path: &str| path.matches(['/', '\\']).count();
    assert_eq!(separators(&expanded), separators(template), "{s:?}");
}

/// Run kei's metadata probe on `bytes` as a HEIC file and assert that it
/// reports the capture date, UTC offset and location of a readable XMP packet.
#[cfg(feature = "xmp")]
pub fn heif_probe_reports_xmp(bytes: &[u8]) {
    crate::download::metadata::fuzz_heif_probe(bytes);
}

/// Parse arbitrary bytes through the fixed-buffer TIFF GPS reader.
pub fn tiff_source_gps(bytes: &[u8]) {
    crate::download::metadata::fuzz_tiff_source_gps(bytes);
}

/// Drive the byte-preserving HEIC XMP writer over arbitrary bytes and
/// assert its safety contract: a rejected rewrite emits nothing, and an
/// accepted rewrite keeps the container HEIF, round-trips the written
/// packet, and preserves every non-XMP item's payload.
pub fn heif_rewrite_xmp_preserves(bytes: &[u8]) {
    crate::download::heif::fuzz_rewrite_xmp_preserves(bytes);
}

/// Drive the movie (MP4 / MOV) XMP Toolkit rewrite and its `movie_layout`
/// checks, and assert `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA`: an accepted
/// rewrite keeps every box outside the XMP packet, padding and the toolkit's
/// user data, and every top-level box its offset.
#[cfg(feature = "xmp")]
pub fn movie_rewrite_preserves_media(bytes: &[u8]) {
    crate::download::metadata::fuzz_movie_rewrite(bytes);
}

/// Drive the PNG XMP Toolkit rewrite and its `png_layout` checks, and
/// assert that an accepted rewrite keeps every non-XMP chunk's bytes, in
/// order, beside exactly one XMP chunk.
#[cfg(feature = "xmp")]
pub fn png_rewrite_preserves_chunks(bytes: &[u8]) {
    crate::download::metadata::fuzz_png_rewrite(bytes);
}

/// Drive the JPEG XMP Toolkit rewrite and assert that an accepted rewrite
/// stays a JPEG and holds the metadata kei records as written.
#[cfg(feature = "xmp")]
pub fn jpeg_rewrite_round_trips(bytes: &[u8]) {
    crate::download::metadata::fuzz_jpeg_rewrite(bytes);
}

/// Drive the TIFF XMP Toolkit rewrite and assert that an accepted rewrite
/// stays a TIFF and holds the metadata kei records as written.
#[cfg(feature = "xmp")]
pub fn tiff_rewrite_round_trips(bytes: &[u8]) {
    crate::download::metadata::fuzz_tiff_rewrite(bytes);
}

/// Merge kei's fields into arbitrary existing XMP sidecar bytes and assert
/// that the merge refuses, or yields a sidecar that parses, holds kei's
/// fields and keeps every property kei neither wrote nor owned.
#[cfg(feature = "xmp")]
pub fn sidecar_merge_keeps_other_fields(bytes: &[u8]) {
    crate::download::metadata::fuzz_sidecar_merge(bytes);
}

#[cfg(test)]
mod tests {
    /// The path checks hold for inputs that reach each of them, so
    /// `cargo test` exercises the harness logic the nightly fuzz pass runs.
    #[test]
    fn fuzz_checks_hold_for_sample_text() {
        for text in [
            "",
            "..",
            "a/../b\\c\u{7}.jpg",
            "{:%Y/{album}}\0../../etc",
            "{album}\\%m\0a\\b/c",
            "{album}/%Y",
        ] {
            super::paths_sanitization(text);
        }
        super::paths_sanitization(&"\u{e9}/".repeat(200));
        super::paths_sanitization(&format!("{}.jpg", "x".repeat(400)));
        super::paths_sanitization(&format!("photo.{}", "x".repeat(400)));
    }
}
