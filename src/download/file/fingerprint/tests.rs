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
