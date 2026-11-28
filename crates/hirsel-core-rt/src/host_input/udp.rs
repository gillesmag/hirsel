use std::sync::atomic::{AtomicU64, Ordering};

const HANDLE: u64 = 1 << 60;

/// Run-wide reservation state. Live opens share one allowance. Replay
/// uses a separate namespace for local carriers after a recorded success.
pub(crate) struct UdpHandles {
    next: AtomicU64,
    #[cfg(feature = "record")]
    replay_next: AtomicU64,
}

impl Default for UdpHandles {
    fn default() -> Self {
        let next = 1;
        #[cfg(all(feature = "testing", feature = "record"))]
        let next =
            if std::env::var_os("HIRSEL_TEST_UDP_EXHAUSTED").is_some_and(|value| value == "1") {
                HANDLE
            } else {
                next
            };
        Self {
            next: AtomicU64::new(next),
            #[cfg(feature = "record")]
            replay_next: AtomicU64::new(1),
        }
    }
}

impl UdpHandles {
    pub(crate) fn is_socket(key: u64) -> bool {
        key & HANDLE != 0 && key < HANDLE * 2
    }

    /// The substituted OS provider includes this reservation in its delivery.
    pub(crate) fn native(&self, count: u64) -> Option<u64> {
        let index = self
            .next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
                (index + count <= HANDLE).then_some(index + count)
            })
            .ok()?;
        Some(HANDLE | index)
    }

    /// A verified successful delivery names local carriers in replay order.
    #[cfg(feature = "record")]
    pub(crate) fn replayed(&self, count: u64) -> u64 {
        HANDLE | self.replay_next.fetch_add(count, Ordering::Relaxed)
    }

    /// An uncrossed port needs the decision before it can publish a call.
    #[inline]
    pub(crate) fn served(&self, _operation: u8, count: u64) -> Option<u64> {
        #[cfg(feature = "record")]
        return crate::tape::observe_handles(
            _operation,
            count,
            || self.native(count),
            || self.replayed(count),
        );
        #[cfg(not(feature = "record"))]
        self.native(count)
    }
}
