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
async fn compute_sha256_hashes_files_larger_than_the_read_buffer() {
    use sha2::{Digest, Sha256};

    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("large.bin");
    let contents = vec![0xABu8; 2 * 1024 * 1024];
    std::fs::write(&file_path, &contents).unwrap();

    let hash = compute_sha256(&file_path).await.unwrap();

    assert_eq!(hash, format!("{:x}", Sha256::digest(&contents)));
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
