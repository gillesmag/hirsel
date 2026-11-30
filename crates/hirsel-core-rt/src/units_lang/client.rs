use super::{Arc, Client, ConnCore};

/// Opaque guest send capability. Serving uses the counted channel address.
/// Recording gives each cloned capability an identity for its own CLOSE frame.
#[repr(C)]
pub struct ClientH {
    #[cfg(feature = "record")]
    client: Client,
    #[cfg(not(feature = "record"))]
    _opaque: [u8; 0],
}

impl ClientH {
    pub(crate) fn publish(client: Client) -> *mut Self {
        #[cfg(feature = "record")]
        {
            Box::into_raw(Box::new(Self { client }))
        }
        #[cfg(not(feature = "record"))]
        {
            Arc::into_raw(client.0).cast_mut().cast()
        }
    }

    /// # Safety
    /// The guest pins this live send capability while borrowing its channel.
    pub(crate) unsafe fn channel(handle: *mut Self) -> *const ConnCore {
        #[cfg(feature = "record")]
        {
            unsafe { Arc::as_ptr(&(*handle).client.0) }
        }
        #[cfg(not(feature = "record"))]
        {
            handle.cast()
        }
    }

    /// # Safety
    /// The caller consumes exactly one guest-owned capability.
    pub(crate) unsafe fn take(handle: *mut Self) -> Client {
        #[cfg(feature = "record")]
        {
            unsafe { Box::from_raw(handle).client }
        }
        #[cfg(not(feature = "record"))]
        {
            Client(unsafe { Arc::from_raw(handle.cast()) })
        }
    }
}
