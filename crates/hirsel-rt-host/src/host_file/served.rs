//! Ownership of the file, listing and server ends of a served port.
use super::*;

#[cfg(feature = "record")]
impl Registry {
    /// Each published File or Entries of the port, by its source handle.
    pub fn served_file_keys(&self, port: &Provider) -> BTreeMap<u64, u64> {
        let Some(owned) = self.owned.existing() else {
            return BTreeMap::new();
        };
        let Some(live) = &owned.live else {
            return BTreeMap::new();
        };
        live.files
            .owned()
            .filter_map(|(key, file)| {
                (file.close_op == RELEASE && file.provider.state == port.state)
                    .then_some((file.handle, key))
            })
            .collect()
    }

    /// Each run designation of a Dir the port answered, by its source handle,
    /// in designation order. A word this Unit already designates elsewhere
    /// is not the port's.
    pub fn served_dir_words(&self, port: &Provider) -> BTreeMap<u64, Vec<u64>> {
        let mut words = BTreeMap::<u64, Vec<u64>>::new();
        let Some(designations) = self.run.designations.existing() else {
            return words;
        };
        for (&word, grant) in &designations.grants {
            if grant.provider.state == port.state && !self.unit_grants.contains_key(&word) {
                words.entry(grant.handle).or_default().push(word);
            }
        }
        words
    }

    /// Move a served end, file or listing to its home tape. The carrier
    /// keeps its original mode, restriction, generation and drop operation.
    pub fn retarget_served(&self, key: u64, provider: Provider, handle: u64) {
        let Some(mut owned) = self.owned.existing() else {
            return;
        };
        if let Some(file) = owned.live.as_mut().and_then(|live| live.files.get_mut(key)) {
            debug_assert!(matches!(file.close_op, CLOSE_SERVED | RELEASE));
            file.provider = provider;
            file.handle = handle;
        }
    }
}

#[cfg(feature = "record")]
unsafe extern "Rust" {
    #[link_name = "hirsel_rt_recording_served_dir"]
    safe fn recorded_dir(provider: &Provider, handle: u64) -> bool;
}

/// A dropped served file or listing queues a Released notice.
pub(super) fn close_op(provider: &Provider, request: &Request) -> u8 {
    let served = hirsel_rt_kernel::cell::owns(provider);
    #[cfg(feature = "record")]
    let served = served || recorded_dir(provider, request.handle);
    if served {
        RELEASE
    } else if request.operation == ENTRIES {
        CLOSE_ENTRIES
    } else {
        CLOSE
    }
}
