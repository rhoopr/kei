use serde_json::Value;

/// Try every CloudKit response struct on the same byte slice. Each call
/// is `serde_json::from_slice::<T>(data)` with the result discarded.
pub fn cloudkit_try_all(data: &[u8]) {
    use crate::icloud::photos::cloudkit::{
        ChangesZoneResponse, ChangesZoneResult, QueryResponse, Record, ZoneId, ZoneListResponse,
    };
    let _ = serde_json::from_slice::<ZoneListResponse>(data);
    let _ = serde_json::from_slice::<QueryResponse>(data);
    let _ = serde_json::from_slice::<Record>(data);
    let _ = serde_json::from_slice::<ChangesZoneResponse>(data);
    let _ = serde_json::from_slice::<ChangesZoneResult>(data);
    let _ = serde_json::from_slice::<ZoneId>(data);
}

/// Try every iCloud auth response struct on the same byte slice, and assert
/// what the raw JSON says: a body with an error or an open two-factor
/// challenge never counts as signed in, and a security-key challenge is seen.
pub fn auth_responses_try_all(data: &[u8]) {
    use crate::auth::responses::{AccountLoginResponse, SrpInitResponse, TwoFactorChallenge};
    let _ = serde_json::from_slice::<SrpInitResponse>(data);
    let raw = serde_json::from_slice::<Value>(data).unwrap_or_default();
    let is_true = |value: &Value, name: &str| value.get(name) == Some(&Value::Bool(true));
    let lists_any = |name: &str| {
        raw.get(name)
            .and_then(Value::as_array)
            .is_some_and(|entries| !entries.is_empty())
    };

    if let Ok(login) = serde_json::from_slice::<AccountLoginResponse>(data) {
        if is_true(&raw, "hasError")
            || is_true(&raw, "has_error")
            || lists_any("serviceErrors")
            || lists_any("service_errors")
        {
            assert!(login.check_errors().is_err(), "an error body must fail");
        }
        let account = raw.get("dsInfo").unwrap_or(&Value::Null);
        let two_factor = account.get("hsaVersion").and_then(Value::as_i64) == Some(2)
            && is_true(account, "hasICloudQualifyingDevice");
        if two_factor
            && (is_true(&raw, "hsaChallengeRequired") || !is_true(&raw, "hsaTrustedBrowser"))
        {
            assert!(
                crate::auth::fuzz_requires_2fa(&login),
                "an open two-factor challenge must not count as signed in"
            );
        }
    }
    if let Ok(challenge) = serde_json::from_slice::<TwoFactorChallenge>(data)
        && (raw
            .get("fsaChallenge")
            .is_some_and(|value| !value.is_null())
            || lists_any("keyNames"))
    {
        assert!(challenge.requires_fido(), "a security key is asked for");
    }
}

/// Parse a TOML config from arbitrary bytes; discards the typed result.
pub fn parse_toml_config(s: &str) {
    let _ = toml::from_str::<crate::config::TomlConfig>(s);
}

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

/// Build a `PhotoAsset` from two CloudKit `Record` JSON values. Returns
/// `()` on success / discard so the harness doesn't name internal types.
/// Inputs that don't deserialize as a `Record` are skipped.
pub fn photo_asset_from_record_json(master: Value, asset: Value) {
    use crate::icloud::photos::asset::PhotoAsset;
    use crate::icloud::photos::cloudkit::Record;
    let Ok(master) = serde_json::from_value::<Record>(master) else {
        return;
    };
    let Ok(asset) = serde_json::from_value::<Record>(asset) else {
        return;
    };
    let _ = PhotoAsset::from_records(master, &asset);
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

/// Read a HEIF file's metadata through the production layout reader: the
/// control boxes, the primary image's XMP packet, its native Exif TIFF,
/// and the capture time in that TIFF. Returns the XMP packet.
pub fn heif_file_layout(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut source = std::io::Cursor::new(bytes);
    let layout = crate::download::heif::FileLayout::read(&mut source, bytes.len() as u64).ok()?;
    let _ = layout.tiff(&mut source);
    let _ = layout.capture_time(&mut source);
    layout.xmp(&mut source).ok().flatten()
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

/// Cheap content-sniff check for HEIC/HEIF/AVIF magic bytes.
pub fn heif_is_heif_content(bytes: &[u8]) -> bool {
    crate::download::heif::is_heif_content(bytes)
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

/// Run the `AssetVersionSize` string parser. It is an inherent `from_str`
/// method, not the `FromStr` trait, returning `Option<Self>`.
pub fn state_enums_from_str(s: &str) {
    let _ = crate::types::AssetVersionSize::from_str(s);
}

#[cfg(test)]
mod tests {
    /// The fuzz checks hold for inputs that reach each of them, so
    /// `cargo test` exercises the harness logic the nightly fuzz pass runs.
    #[test]
    fn fuzz_checks_hold_for_sample_text() {
        for body in [
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}, "hsaTrustedBrowser": true}"#,
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}}"#,
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}, "hsaChallengeRequired": true, "hsaTrustedBrowser": true}"#,
            r#"{"hasError": true}"#,
            r#"{"service_errors": [{}]}"#,
            r#"{"fsaChallenge": {}}"#,
            r#"{"keyNames": ["key"]}"#,
            "[]",
        ] {
            super::auth_responses_try_all(body.as_bytes());
        }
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
