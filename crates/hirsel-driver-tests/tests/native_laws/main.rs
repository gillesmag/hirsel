//! End-to-end native compiler laws. Preserve the `native::tests` selectors
//! used by the native execution lanes when moving them off the driver unit harness.
hirsel_guard::install!();

use hirsel_core_driver::testing::*;
use hirsel_core_driver::*;
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use hirsel_core_ir::{Identity, Module};
use hirsel_core_resolve::{CorpusManifest, PackageManifest};
use hirsel_meter as meter;
use hirsel_store as store;
use hirsel_test_platform::{loopback, openat2_required};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

mod native;
mod terminal_fixture;

mod tests {
    use super::*;

    pub(super) fn request(source: &str, dir: &Path) -> CheckRequest {
        CheckRequest {
            manifest: None,
            inputs: hirsel_driver_fixtures::request_inputs(source, dir),
            store: dir.join("store"),
            library: LibraryInput::Sources,
            entry: None,
        }
    }
}

fn configured(mut options: NativeOptions, set: impl FnOnce(&mut NativeOptions)) -> NativeOptions {
    set(&mut options);
    options
}
