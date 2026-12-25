use thiserror::Error;

/// How to turn off Advanced Data Protection, for the errors it causes.
pub(crate) const TURN_OFF_ADP: &str = "\
Change both settings on your iPhone or iPad, then run kei again:
  1. Turn off ADP: Settings > [your name] > iCloud > Advanced Data Protection
  2. Allow web access: Settings > [your name] > iCloud > iCloud.com > Allow Data Access \
(before iOS 26.4: Access iCloud Data on the Web)
For the steps on a Mac, see https://github.com/rhoopr/kei/blob/main/docs/sign-in.md#turn-off-adp-and-turn-on-web-access";

#[derive(Error, Debug)]
pub enum ICloudError {
    #[error("{0}")]
    IndexingUnavailable(&'static str),
    #[error("Could not connect to iCloud: {0}")]
    Connection(String),
    /// iCloud refused the request as busy after kei's retries: HTTP 429 or
    /// 503, or a CloudKit answer to try again later.
    #[error("iCloud is busy: {0}")]
    Busy(String),
    #[error(
        "iCloud Photos is not available through Apple's web API ({code}): {reason}\n\n\
         This usually means one of:\n\
         - iCloud Photos setup is not finished. Sign in at https://www.icloud.com/ and open Photos once.\n\
         - Advanced Data Protection (ADP) is on. {TURN_OFF_ADP}"
    )]
    ServiceNotActivated { code: String, reason: String },
    /// CloudKit rejected the request with an auth-class HTTP status. Typically
    /// 401 (stale session), 403 (rotated routing cookie or an ADP edge case
    /// not caught earlier), or - rarely - another 4xx that maps to the same
    /// recovery path. The caller should invalidate any cached session data
    /// and re-authenticate with SRP before retrying.
    #[error("iCloud Photos rejected the saved session (HTTP {status})")]
    SessionExpired { status: u16 },
    /// CloudKit returned HTTP 421 Misdirected Request. The HTTP/2 connection
    /// was routed to the wrong CloudKit partition; the caller should reset
    /// the connection pool and retry on a fresh connection.
    #[error("iCloud sent the request to the wrong server (HTTP 421)")]
    MisdirectedRequest,
}

const _: () = assert!(std::mem::size_of::<ICloudError>() <= 80);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_display_contains_message() {
        let err = ICloudError::Connection("timeout reached".into());
        let display = err.to_string();
        assert!(
            display.contains("timeout reached"),
            "expected display to contain the message, got: {display}"
        );
    }

    #[test]
    fn service_not_activated_display_mentions_code_reason_and_adp() {
        let err = ICloudError::ServiceNotActivated {
            code: "ZONE_NOT_FOUND".into(),
            reason: "service unavailable".into(),
        };
        let display = err.to_string();
        assert!(
            display.contains("ZONE_NOT_FOUND"),
            "expected display to contain the code, got: {display}"
        );
        assert!(
            display.contains("service unavailable"),
            "expected display to contain the reason, got: {display}"
        );
        assert!(
            display.contains("Advanced Data Protection"),
            "expected display to mention Advanced Data Protection, got: {display}"
        );
    }
}
