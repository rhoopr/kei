//! Global bandwidth throttle for download streams.
//!
//! A single shared token bucket caps total byte throughput across every
//! concurrent download. Wraps `async_speed_limit::Limiter` so the rest of
//! the crate can hold a typed newtype rather than depending on that crate
//! at call sites.
//!
//! Build one [`BandwidthLimiter`] per sync, share it by value (it's `Clone`
//! and the underlying bucket is already shared), and call
//! [`BandwidthLimiter::consume`] before writing each received chunk. When no
//! limit is configured, downloads hold `None` and skip the call entirely.

use async_speed_limit::{Limiter, clock::StandardClock};

#[derive(Clone)]
pub(crate) struct BandwidthLimiter {
    inner: Limiter<StandardClock>,
}

impl BandwidthLimiter {
    pub(crate) fn new(bytes_per_sec: u64) -> Self {
        Self {
            #[allow(
                clippy::cast_precision_loss,
                reason = "bandwidth limits are configured by humans and fit easily in f64 precision"
            )]
            inner: <Limiter>::builder(bytes_per_sec as f64).build(),
        }
    }

    /// Block the caller until `n` bytes of budget are available.
    ///
    /// The underlying limiter handles oversized requests correctly: a chunk
    /// larger than one bucket refill simply waits longer.
    pub(crate) async fn consume(&self, n: usize) {
        self.inner.consume(n).await;
    }

    /// [`Self::consume`] unless `token` is cancelled first, which gives
    /// `false`.
    pub(crate) async fn consume_or_cancel(
        &self,
        n: usize,
        token: &tokio_util::sync::CancellationToken,
    ) -> bool {
        tokio::select! {
            biased;
            () = token.cancelled() => false,
            () = self.consume(n) => true,
        }
    }

    pub(crate) fn bytes_per_sec(&self) -> u64 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "speed_limit is a non-negative rate configured as u64 originally; round-tripping is lossless for realistic values"
        )]
        let v = self.inner.speed_limit() as u64;
        v
    }
}

impl std::fmt::Debug for BandwidthLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BandwidthLimiter")
            .field("bytes_per_sec", &self.bytes_per_sec())
            .finish()
    }
}
