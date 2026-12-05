//! The one scratch root every in-process operator law builds its pins, state and code under.
//!
//! The context trust walk checks each ancestor of a pin up to `/`. A law must not depend on who
//! owns the executor's own ancestors (on the remote executor `/` belongs to `nobody`), so the
//! walk treats each law's root as its boundary: the root itself is still checked for owner and
//! mode, and nothing above it is. Only test builds have the registry; a production walk always
//! reaches `/`. Laws that run the bare driver as a subprocess walk to `/` as a real operator
//! does, and keep their operator-owned fixture root from the test launcher.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static CEILINGS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A private (0700), canonical, operator-owned directory that bounds the context trust walk
/// of the paths under it for the life of the test process.
pub(crate) fn operator_test_root() -> tempfile::TempDir {
    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .unwrap();
    let root = tempfile::tempdir_in(parent).unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    CEILINGS.lock().unwrap().push(root.path().to_owned());
    root
}

pub(super) fn is_ceiling(dir: &Path) -> bool {
    CEILINGS.lock().unwrap().iter().any(|root| root == dir)
}
