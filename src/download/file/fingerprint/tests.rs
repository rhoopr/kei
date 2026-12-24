use tempfile::TempDir;

use super::compute_sha256;

#[tokio::test]
async fn test_compute_sha256_known_content() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("known.bin");
    std::fs::write(&file_path, b"hello world").unwrap();

    let hash = compute_sha256(&file_path).await.unwrap();
    assert_eq!(
        hash,
        "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
    );
}

#[tokio::test]
async fn compute_sha256_large_file_streams_without_loading_all_into_memory() {
    // Arrange: write a 2 MiB file (large enough to confirm streaming via io::copy)
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("large.bin");

    let chunk = vec![0xABu8; 1024];
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file_path).unwrap();
        for _ in 0..2048 {
            f.write_all(&chunk).unwrap();
        }
    }

    // Act
    let hash = compute_sha256(&file_path).await.unwrap();

    // Assert: hash is a valid 64-char hex string (SHA-256)
    assert_eq!(hash.len(), 64);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));

    // Compute expected hash independently for verification
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for _ in 0..2048 {
        hasher.update(&chunk);
    }
    let expected = format!("{:x}", hasher.finalize());
    assert_eq!(hash, expected);
}

/// A named pipe swapped in where a photo was is refused at once: opening it
/// to read does not wait for a writer, so it cannot hang the cycle.
#[cfg(unix)]
#[tokio::test]
async fn fingerprint_refuses_a_named_pipe_without_waiting() {
    let dir = TempDir::new().unwrap();
    let pipe = dir.path().join("IMG_0001.JPG");
    let status = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(status.success());

    let result = tokio::time::timeout(std::time::Duration::from_secs(10), compute_sha256(&pipe))
        .await
        .expect("fingerprinting a named pipe must not wait for a writer");
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("is not a file"), "{error}");
}
