use std::path::{Path, PathBuf};

use base64::Engine;
use tempfile::TempDir;

use super::super::temp_download_path;
use super::{displaced_candidates, staging_path};

#[test]
fn displaced_candidates_are_the_staging_files_and_backups_of_one_destination() {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("IMG_0001.JPG");
    let v1 = staging_path(&copy, b"v1", ".kei-part").unwrap();
    let v2 = staging_path(&copy, b"v2", ".kei-part").unwrap();
    let name = |path: &std::path::Path, extra: &str| {
        let mut name = path.as_os_str().to_os_string();
        name.push(extra);
        std::path::PathBuf::from(name)
    };
    let backup = name(&v2, ".repair-backup");
    let numbered = name(&v2, ".repair-backup-3");
    for path in [&v1, &v2, &backup, &numbered] {
        std::fs::write(path, b"x").unwrap();
    }
    // Not candidates: another destination's staging file, another suffix,
    // a name with something after the backup number, and the copy itself.
    let other = staging_path(&dir.path().join("IMG_0002.JPG"), b"v1", ".kei-part").unwrap();
    let unrelated = [
        other,
        staging_path(&copy, b"v1", ".other").unwrap(),
        name(&v2, ".repair-backup-3x"),
        name(&v2, ".repair-backup-"),
        copy.clone(),
    ];
    for path in &unrelated {
        std::fs::write(path, b"x").unwrap();
    }

    let mut expected = vec![v1, v2, backup, numbered];
    expected.sort();
    assert_eq!(displaced_candidates(&copy, ".kei-part").unwrap(), expected);
    assert!(
        displaced_candidates(&dir.path().join("gone/IMG.JPG"), ".kei-part")
            .unwrap()
            .is_empty()
    );
}

// --- temp_download_path: the staging path a download of iCloud's base64
// checksum uses ---

#[test]
fn test_temp_download_path_valid_checksum() {
    // Base64 "AAAA" decodes to [0, 0, 0], base32 encodes to "AAAAA"
    let path = PathBuf::from("/photos/test.jpg");
    let result = temp_download_path(&path, "AAAA", ".kei-tmp").unwrap();
    assert_eq!(result.parent().unwrap(), Path::new("/photos"));
    assert!(result.to_string_lossy().ends_with(".kei-tmp"));
}

#[test]
fn test_temp_download_path_derives_from_checksum() {
    let path = PathBuf::from("/photos/test.jpg");
    let result1 = temp_download_path(&path, "AAAA", ".kei-tmp").unwrap();
    let result2 = temp_download_path(&path, "AAAB", ".kei-tmp").unwrap();
    // Different checksums should produce different temp filenames
    assert_ne!(result1, result2);
}

#[test]
fn test_temp_download_path_same_checksum_independent_destinations() {
    let path1 = PathBuf::from("/photos/a.jpg");
    let path2 = PathBuf::from("/photos/b.jpg");
    let result1 = temp_download_path(&path1, "AAAA", ".kei-tmp").unwrap();
    let result2 = temp_download_path(&path2, "AAAA", ".kei-tmp").unwrap();
    // Independent destinations must never share staging bytes.
    assert_ne!(result1, result2);
    assert_eq!(
        result1,
        temp_download_path(&path1, "AAAA", ".kei-tmp").unwrap()
    );
}

#[test]
fn test_temp_download_path_invalid_base64() {
    let path = PathBuf::from("/photos/test.jpg");
    let result = temp_download_path(&path, "not-valid-base64!!!", ".kei-tmp");
    assert!(result.is_err());
}

#[test]
fn test_temp_download_path_custom_suffix() {
    let path = PathBuf::from("/photos/test.jpg");
    let result = temp_download_path(&path, "AAAA", ".downloading").unwrap();
    assert!(result.to_string_lossy().ends_with(".downloading"));
}

#[test]
fn test_temp_download_path_part_suffix() {
    // Verify .part still works when explicitly configured
    let path = PathBuf::from("/photos/test.jpg");
    let result = temp_download_path(&path, "AAAA", ".part").unwrap();
    assert!(result.to_string_lossy().ends_with(".part"));
}

#[test]
fn temp_download_path_empty_checksum_fails() {
    // Empty base64 decodes successfully to zero bytes. That must still
    // be rejected because accepting it would make every malformed
    // checksum share the same suffix-only temp path.
    let path = PathBuf::from("/photos/IMG_0001.JPG");
    let result = temp_download_path(&path, "", ".kei-tmp");
    assert!(
        result.is_err(),
        "empty checksum must not produce a shared .kei-tmp path"
    );
}

#[test]
fn temp_download_path_different_directories_produce_different_paths() {
    // Arrange: two target files in different directories, same checksum
    let path_a = PathBuf::from("/photos/2024/test.jpg");
    let path_b = PathBuf::from("/photos/2025/test.jpg");
    let checksum = "AAAA";

    // Act
    let result_a = temp_download_path(&path_a, checksum, ".kei-tmp").unwrap();
    let result_b = temp_download_path(&path_b, checksum, ".kei-tmp").unwrap();

    // Assert: temp files land in their respective parent directories
    assert_eq!(result_a.parent().unwrap(), Path::new("/photos/2024"));
    assert_eq!(result_b.parent().unwrap(), Path::new("/photos/2025"));
    assert_ne!(result_a, result_b);
    // The absolute destination is part of the staging identity.
    assert_ne!(result_a.file_name(), result_b.file_name());
}

#[test]
fn temp_download_path_url_unsafe_base64_chars_produce_safe_filename() {
    // Arrange: base64 with '+' and '/' characters (URL-unsafe)
    // "+/+/" decodes to [0xFB, 0xFF, 0xBF] — valid base64 with unsafe chars
    let path = PathBuf::from("/photos/test.jpg");
    let checksum = "+/+/";

    // Act
    let result = temp_download_path(&path, checksum, ".kei-tmp").unwrap();

    // Assert: the resulting filename must not contain '+' or '/'
    let filename = result.file_name().unwrap().to_str().unwrap();
    assert!(!filename.contains('+'), "filename should not contain '+'");
    assert!(!filename.contains('/'), "filename should not contain '/'");
    // Base32 alphabet is A-Z, 2-7 — verify the stem uses only those
    let stem = filename
        .strip_suffix(".kei-tmp")
        .unwrap()
        .strip_prefix("kei-v1-")
        .unwrap();
    assert!(
        stem.chars()
            .all(|c| c == '-' || c.is_ascii_uppercase() || ('2'..='7').contains(&c)),
        "base32 stem should only contain A-Z and 2-7, got: {stem}"
    );
}

#[test]
fn staging_identity_is_bounded_stable_and_generation_sensitive() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(format!("{}.jpg", "x".repeat(200)));
    let checksum = base64::engine::general_purpose::STANDARD.encode([7u8; 1024]);
    let part = temp_download_path(&path, &checksum, ".custom").unwrap();
    assert_eq!(part.file_name().unwrap().len(), 119);
    assert_eq!(
        part,
        temp_download_path(&path, &checksum, ".custom").unwrap()
    );
    assert_ne!(part, temp_download_path(&path, "AAAA", ".custom").unwrap());
    assert_eq!(
        part,
        temp_download_path(
            &dir.path().join(".").join(path.file_name().unwrap()),
            &checksum,
            ".custom"
        )
        .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn staging_identity_preserves_non_utf8_destination_names() {
    use std::os::unix::ffi::OsStringExt;
    let dir = TempDir::new().unwrap();
    let a = dir
        .path()
        .join(std::ffi::OsString::from_vec(b"a-\xff.jpg".to_vec()));
    let b = dir
        .path()
        .join(std::ffi::OsString::from_vec(b"a-\xfe.jpg".to_vec()));
    assert_ne!(
        temp_download_path(&a, "AAAA", ".part").unwrap(),
        temp_download_path(&b, "AAAA", ".part").unwrap()
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn staging_identity_coordinates_case_equivalent_destinations() {
    let dir = TempDir::new().unwrap();
    let a = temp_download_path(&dir.path().join("A.jpg"), "AAAA", ".part").unwrap();
    let b = temp_download_path(&dir.path().join("a.JPG"), "AAAA", ".part").unwrap();
    assert_eq!(a.file_name(), b.file_name());
}
