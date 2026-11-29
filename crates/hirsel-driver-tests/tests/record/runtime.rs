use crate::support::workspace;
use hirsel_driver_fixtures::record_runtime;
use std::path::PathBuf;

pub fn env_record_runtime() -> PathBuf {
    record_runtime(&workspace())
}

pub fn env_observe_runtime() -> PathBuf {
    workspace()
        .join(std::env::var_os("HIRSEL_CORE_RT_PROF_RECORD_ARCHIVE").unwrap())
        .canonicalize()
        .unwrap()
}
