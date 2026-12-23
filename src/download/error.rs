use thiserror::Error;

/// Typed download errors enabling retry classification.
///
/// The `is_retryable()` method distinguishes transient failures (server errors,
/// rate limits, content-length mismatches from truncated transfers) from
/// permanent ones (auth errors, disk failures) so the retry loop can abort early.
/// `, expected N bytes` when the server said how large the file is.
fn expected_size(content_length: Option<u64>) -> String {
    content_length.map_or_else(String::new, |bytes| format!(", expected {bytes} bytes"))
}

#[derive(Debug, Error)]
pub(crate) enum DownloadError {
    #[error("iCloud returned HTTP {status} while downloading {path}")]
    HttpStatus {
        status: u16,
        path: Box<str>,
        /// The server's `Retry-After`, capped. Not shown to the user.
        retry_after: Option<std::time::Duration>,
    },

    #[error(
        "The download of {path} has the wrong size: expected {expected} bytes, received {received}"
    )]
    ContentLengthMismatch {
        path: Box<str>,
        expected: u64,
        received: u64,
    },

    #[error("Could not read or write the download on disk: {0}")]
    Disk(Box<std::io::Error>),

    #[error(
        "Download failed for {path} after {bytes_written} bytes (HTTP {status}{}): {source}",
        expected_size(*content_length)
    )]
    Http {
        source: Box<dyn std::error::Error + Send + Sync>,
        path: Box<str>,
        status: u16,
        content_length: Option<u64>,
        bytes_written: u64,
    },

    #[error("The download of {path} was rejected: {reason}")]
    InvalidContent { path: Box<str>, reason: Box<str> },

    #[error("Download was interrupted for {path} after {bytes_written} bytes")]
    Interrupted { path: Box<str>, bytes_written: u64 },

    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<std::io::Error> for DownloadError {
    fn from(e: std::io::Error) -> Self {
        Self::Disk(Box::new(e))
    }
}

// Verify boxing keeps enum small — guards against regressions from adding unboxed large variants.
const _: () = assert!(std::mem::size_of::<DownloadError>() <= 88);

impl DownloadError {
    /// Whether this error is transient and worth retrying.
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::HttpStatus { status, .. } => *status == 429 || *status >= 500,
            Self::ContentLengthMismatch { .. }
            | Self::InvalidContent { .. }
            | Self::Http { .. } => true,
            Self::Disk(_) | Self::Interrupted { .. } | Self::Other(_) => false,
        }
    }

    /// How long the server asked kei to wait before the next attempt.
    pub const fn retry_after(&self) -> Option<std::time::Duration> {
        match self {
            Self::HttpStatus { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Whether this error indicates HTTP 429 or upstream 503 — i.e. Apple is
    /// signalling we should back off. Support diagnostics use it to classify
    /// download failures.
    pub const fn is_rate_limited(&self) -> bool {
        match self {
            Self::HttpStatus { status, .. } => *status == 429 || *status == 503,
            _ => false,
        }
    }

    /// Whether the download server refused this URL: HTTP 401, 403, 404 or
    /// 410. Download URLs are signed and expire, and an expired one gets any
    /// of these. Retrying the same URL only burns attempts, so the sync asks
    /// iCloud for a fresh URL once and then marks the copy failed. Only a
    /// response status counts: an error while reading the body is not a
    /// refusal.
    pub const fn is_refused_url(&self) -> bool {
        matches!(
            self,
            Self::HttpStatus {
                status: 401 | 403 | 404 | 410,
                ..
            }
        )
    }

    pub const fn is_interrupted(&self) -> bool {
        matches!(self, Self::Interrupted { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_error_shows_the_expected_size_only_when_known() {
        let error = |content_length| DownloadError::Http {
            source: "connection reset".into(),
            path: "IMG_0001.JPG".into(),
            status: 200,
            content_length,
            bytes_written: 10,
        };
        assert_eq!(
            error(Some(1234)).to_string(),
            "Download failed for IMG_0001.JPG after 10 bytes (HTTP 200, expected 1234 bytes): connection reset"
        );
        assert_eq!(
            error(None).to_string(),
            "Download failed for IMG_0001.JPG after 10 bytes (HTTP 200): connection reset"
        );
    }

    #[test]
    fn is_rate_limited_429() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 429,
            path: "x".into(),
        };
        assert!(e.is_rate_limited());
    }

    #[test]
    fn is_rate_limited_503() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 503,
            path: "x".into(),
        };
        assert!(e.is_rate_limited());
    }

    #[test]
    fn is_rate_limited_500_is_not() {
        // Other 5xx errors are retryable but don't imply rate-limiting
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 500,
            path: "x".into(),
        };
        assert!(!e.is_rate_limited());
        assert!(e.is_retryable());
    }

    #[test]
    fn is_rate_limited_404_is_not() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 404,
            path: "x".into(),
        };
        assert!(!e.is_rate_limited());
    }

    #[test]
    fn is_rate_limited_non_http_variants() {
        let e = DownloadError::Disk(Box::new(std::io::Error::other("boom")));
        assert!(!e.is_rate_limited());
        let e = DownloadError::InvalidContent {
            path: "x".into(),
            reason: "y".into(),
        };
        assert!(!e.is_rate_limited());
    }

    #[test]
    fn test_http_404_not_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 404,
            path: "x".into(),
        };
        assert!(!e.is_retryable());
    }

    #[test]
    fn refused_url_statuses_are_not_retried_on_the_same_url() {
        for status in [401, 403, 404, 410] {
            let e = DownloadError::HttpStatus {
                retry_after: None,
                status,
                path: "x".into(),
            };
            assert!(e.is_refused_url(), "{status}");
            assert!(!e.is_retryable(), "{status}");
        }
        for status in [400, 416, 429, 500, 503] {
            let e = DownloadError::HttpStatus {
                retry_after: None,
                status,
                path: "x".into(),
            };
            assert!(!e.is_refused_url(), "{status}");
        }
    }

    #[test]
    fn test_http_401_not_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 401,
            path: "x".into(),
        };
        assert!(!e.is_retryable());
    }

    #[test]
    fn test_http_403_not_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 403,
            path: "x".into(),
        };
        assert!(!e.is_retryable());
    }

    #[test]
    fn test_http_429_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 429,
            path: "x".into(),
        };
        assert!(e.is_retryable());
    }

    #[test]
    fn test_http_500_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 500,
            path: "x".into(),
        };
        assert!(e.is_retryable());
    }

    #[test]
    fn test_http_503_retryable() {
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 503,
            path: "x".into(),
        };
        assert!(e.is_retryable());
    }

    #[test]
    fn test_disk_not_retryable() {
        let e = DownloadError::Disk(Box::new(std::io::Error::other("disk full")));
        assert!(!e.is_retryable());
    }

    #[test]
    fn test_other_not_retryable() {
        let e = DownloadError::Other(anyhow::anyhow!("unknown"));
        assert!(!e.is_retryable());
    }

    #[test]
    fn interrupted_not_retryable_and_is_classified() {
        let e = DownloadError::Interrupted {
            path: "photo.jpg".into(),
            bytes_written: 512,
        };

        assert!(!e.is_retryable());
        assert!(e.is_interrupted());
        assert!(!e.is_refused_url());
        assert!(
            e.to_string().contains("512"),
            "display should include bytes written"
        );
    }

    #[test]
    fn test_http_connection_error_retryable() {
        // Create a reqwest::Error by requesting an unreachable address
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(reqwest::Client::new().get("http://127.0.0.1:1").send())
            .unwrap_err();
        let e = DownloadError::Http {
            source: Box::new(err),
            path: "x".into(),
            status: 0,
            content_length: None,
            bytes_written: 0,
        };
        assert!(e.is_retryable());
    }

    #[test]
    fn test_content_length_mismatch_retryable() {
        let e = DownloadError::ContentLengthMismatch {
            path: "video.mov".into(),
            expected: 1_073_741_824,
            received: 1_060_000_000,
        };
        assert!(e.is_retryable());
        assert!(!e.is_refused_url());
    }

    #[test]
    fn test_disk_not_a_refused_url() {
        let e = DownloadError::Disk(Box::new(std::io::Error::other("disk full")));
        assert!(!e.is_refused_url());
    }

    #[test]
    fn display_content_length_mismatch_includes_expected_and_received() {
        // Arrange
        let e = DownloadError::ContentLengthMismatch {
            path: "photo.jpg".into(),
            expected: 5000,
            received: 3200,
        };

        // Act
        let msg = e.to_string();

        // Assert
        assert!(msg.contains("photo.jpg"), "Display should include the path");
        assert!(
            msg.contains("5000"),
            "Display should include expected bytes"
        );
        assert!(
            msg.contains("3200"),
            "Display should include received bytes"
        );
    }

    #[test]
    fn display_http_status_includes_status_and_path() {
        // Arrange
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 502,
            path: "/photos/abc.heic".into(),
        };

        // Act
        let msg = e.to_string();

        // Assert
        assert!(
            msg.contains("502"),
            "Display should include the status code"
        );
        assert!(
            msg.contains("/photos/abc.heic"),
            "Display should include the path"
        );
    }

    #[test]
    fn display_disk_includes_io_error_message() {
        // Arrange
        let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        let e = DownloadError::Disk(Box::new(io_err));

        // Act
        let msg = e.to_string();

        // Assert
        assert!(
            msg.contains("permission denied"),
            "Display should include the underlying IO error message"
        );
    }

    #[test]
    fn body_error_with_401_status_is_not_a_refused_url() {
        // The Http variant (mid-stream error) is distinct from HttpStatus.
        // Even with status 401, Http is always retryable and never a refused URL.
        // Arrange
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(reqwest::Client::new().get("http://127.0.0.1:1").send())
            .unwrap_err();
        let e = DownloadError::Http {
            source: Box::new(err),
            path: "x".into(),
            status: 401,
            content_length: None,
            bytes_written: 0,
        };

        // Act / Assert
        assert!(
            !e.is_refused_url(),
            "an error while reading the body is never a refused URL"
        );
    }

    #[test]
    fn body_error_with_403_status_is_not_a_refused_url() {
        // Arrange
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(reqwest::Client::new().get("http://127.0.0.1:1").send())
            .unwrap_err();
        let e = DownloadError::Http {
            source: Box::new(err),
            path: "x".into(),
            status: 403,
            content_length: None,
            bytes_written: 0,
        };

        // Act / Assert
        assert!(
            !e.is_refused_url(),
            "an error while reading the body is never a refused URL"
        );
    }

    #[test]
    fn download_error_implements_std_error_trait() {
        // Verify DownloadError can be used as an anyhow::Error source,
        // which requires implementing std::error::Error.
        // Arrange
        let e = DownloadError::HttpStatus {
            retry_after: None,
            status: 500,
            path: "test.jpg".into(),
        };

        // Act — wrap in anyhow to prove it implements std::error::Error + Send + Sync
        let anyhow_err: anyhow::Error = e.into();

        // Assert
        assert!(
            anyhow_err.to_string().contains("500"),
            "Wrapped error should preserve the Display output"
        );
    }

    #[test]
    fn other_variant_not_retryable_and_not_a_refused_url() {
        // Arrange
        let e = DownloadError::Other(anyhow::anyhow!("unexpected parse failure"));

        // Act / Assert
        assert!(!e.is_retryable(), "Other variant should not be retryable");
        assert!(!e.is_refused_url(), "Other variant is not a refused URL");
    }

    #[test]
    fn test_invalid_content_retryable() {
        let e = DownloadError::InvalidContent {
            path: "photo.heic".into(),
            reason: "file contains HTML".into(),
        };
        assert!(e.is_retryable());
        assert!(!e.is_refused_url());
    }

    #[test]
    fn display_invalid_content_includes_path_and_reason() {
        let e = DownloadError::InvalidContent {
            path: "photo.jpg".into(),
            reason: "file header does not match expected format for .jpg".into(),
        };
        let msg = e.to_string();
        assert!(msg.contains("photo.jpg"));
        assert!(msg.contains("does not match"));
    }

    #[test]
    fn other_variant_display_is_transparent() {
        // The #[error(transparent)] attribute means Display delegates to the inner error.
        // Arrange
        let inner_msg = "json decode failed";
        let e = DownloadError::Other(anyhow::anyhow!(inner_msg));

        // Act
        let msg = e.to_string();

        // Assert
        assert_eq!(
            msg, inner_msg,
            "Other variant Display should match inner error"
        );
    }
}
