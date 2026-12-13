use super::*;
#[path = "inputs.rs"]
mod inputs;
use hirsel_driver_fixtures::recording::{
    RL7_UNITS, rl8_root_frames, u4_patched, u4_replay, u4_take_to_99, unit_streams,
};
use hirsel_driver_fixtures::{
    PACKAGE_D, PACKAGE_MAIN, PACKAGE_X, PACKAGE_X_SOURCE, PACKAGE_Y, PACKAGE_Y_SOURCE,
    PROP_LAW_PACKAGE, appending_driver, http_reply_bytes, observed_tape_run, package_bundle,
    package_entry, tape_run,
};
use inputs::{env_record_runtime, native_options, source_request, standalone_options};

use hirsel_driver_fixtures::{assert_not_started, run_clean};
use hirsel_native_fixtures::{
    PackageLaw,
    process::{start_resident, stop_resident},
};

include!("prof_native.rs");
include!("prof_release_bundle.rs");
include!("foreign_thunk_native.rs");
#[path = "fault_fixture.rs"]
mod fault_fixture;
include!("provider_m3_native.rs");
include!("instance_ir_native.rs");
include!("startup_native.rs");
include!("installed_exec_native.rs");
include!("test_run_suite.rs");
#[path = "store_recovery.rs"]
mod store_recovery;
include!("clone_native.rs");
include!("record_native.rs");
include!("source_sites_native.rs");
include!("facts_native.rs");
include!("object_key_native.rs");
include!("staged_object_native.rs");
include!("instance_record_native.rs");
include!("prebuild_native.rs");
include!("image_unit_native.rs");
include!("std_release_native.rs");
include!("reach_native.rs");
include!("installed_packed_std_native.rs");
include!("link_input_native.rs");
include!("link_closure_native.rs");
include!("recording_build_native.rs");
include!("tls_serve_native.rs");
include!("https_serve_native.rs");
include!("public_reach_native.rs");
include!("request_sequences.rs");
include!("revision_native.rs");
include!("build_identity.rs");
