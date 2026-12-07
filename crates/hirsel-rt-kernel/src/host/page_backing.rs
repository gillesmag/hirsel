pub(crate) enum Backing {
    Slab(crate::shards::Slab),
    Dedicated(crate::extent::Extent),
    #[cfg(target_os = "linux")]
    File(crate::host::file_buffers::Backing),
}

impl Backing {
    pub(crate) fn dedicated(&self) -> &crate::extent::Extent {
        match self {
            Self::Dedicated(extent) => extent,
            #[expect(clippy::unreachable, reason = "callers pass reusable extents")]
            _ => unreachable!("expected a reusable dedicated extent"),
        }
    }
}

impl Backing {
    pub(crate) fn is_file(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::File(_) => true,
            Self::Dedicated(_) | Self::Slab(_) => false,
        }
    }
    pub(crate) fn return_to(self, stock: &dyn crate::extent::HeapStock) {
        match self {
            Self::Slab(slab) => stock.put_slab(slab),
            Self::Dedicated(extent) => stock.put_page(extent),
            #[cfg(target_os = "linux")]
            Self::File(_) => (),
        }
    }
}
