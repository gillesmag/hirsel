//! Link-time addresses for PACK-2. A row takes its defining item so rustc
//! declares the function with its actual signature in the consuming image.

#![deny(unsafe_code)]
#![allow(non_upper_case_globals)]

mod functions {
    pub(super) use crate::contain::*;
    pub(super) use crate::data_decode::*;
    pub(super) use crate::destination::*;
    pub(super) use crate::flow::native::*;
    pub(super) use crate::process::*;
    pub(super) use crate::provide::clock::*;
    pub(super) use crate::provide::payload::*;
    pub(super) use crate::provide::random::*;
    pub(super) use crate::provide::udp::*;
    pub(super) use crate::provide::*;
    pub(super) use crate::test_teardown::*;
    pub(super) use hirsel_rt_host::argon2id::*;
    pub(super) use hirsel_rt_host::crc::*;
    pub(super) use hirsel_rt_host::crc32::*;
    pub(super) use hirsel_rt_host::crc32c::*;
    pub(super) use hirsel_rt_host::cred::*;
    pub(super) use hirsel_rt_host::crypto_packet::*;
    pub(super) use hirsel_rt_host::ct::*;
    pub(super) use hirsel_rt_host::entry::hirsel_core_launch_word;
    pub(super) use hirsel_rt_host::env::*;
    pub(super) use hirsel_rt_host::exec::narrow::*;
    pub(super) use hirsel_rt_host::exec_runtime::*;
    pub(super) use hirsel_rt_host::host::handover::abi::*;
    pub(super) use hirsel_rt_host::host_file::*;
    pub(super) use hirsel_rt_host::host_ops::*;
    pub(super) use hirsel_rt_host::media::agreement::*;
    pub(super) use hirsel_rt_host::media::import::*;
    pub(super) use hirsel_rt_host::media::packet::*;
    pub(super) use hirsel_rt_host::media::pq::*;
    pub(super) use hirsel_rt_host::media::schedule::*;
    pub(super) use hirsel_rt_host::media::sframe::*;
    pub(super) use hirsel_rt_host::media::transitions::*;
    pub(super) use hirsel_rt_host::media::*;
    pub(super) use hirsel_rt_host::net::*;
    pub(super) use hirsel_rt_host::places::*;
    pub(super) use hirsel_rt_host::resolve::*;
    pub(super) use hirsel_rt_host::runner_bindings::*;
    pub(super) use hirsel_rt_host::scram::*;
    pub(super) use hirsel_rt_host::secret::hse1::*;
    pub(super) use hirsel_rt_host::secret::kdf::*;
    pub(super) use hirsel_rt_host::secret::key::*;
    pub(super) use hirsel_rt_host::secret::key_share::*;
    pub(super) use hirsel_rt_host::secret::redact::*;
    pub(super) use hirsel_rt_host::secret::sign_generation::*;
    pub(super) use hirsel_rt_host::secret::ticket::*;
    pub(super) use hirsel_rt_host::secret::*;
    pub(super) use hirsel_rt_host::sha1::*;
    pub(super) use hirsel_rt_host::sha256::*;
    pub(super) use hirsel_rt_host::sha512::*;
    pub(super) use hirsel_rt_host::signature::*;
    pub(super) use hirsel_rt_host::stdin::*;
    pub(super) use hirsel_rt_host::stdin_secret::*;
    pub(super) use hirsel_rt_host::tls::*;
    pub(super) use hirsel_rt_host::tls_server::*;
    pub(super) use hirsel_rt_host::udp_net::abi::*;
    pub(super) use hirsel_rt_host::unix_net::*;
    pub(super) use hirsel_rt_host::xxh3::*;
    pub(super) use hirsel_rt_host::zero::*;
    pub(super) use hirsel_rt_kernel::abi::*;
    pub(super) use hirsel_rt_kernel::causes::*;
    pub(super) use hirsel_rt_kernel::channel::*;
    pub(super) use hirsel_rt_kernel::code::held::*;
    pub(super) use hirsel_rt_kernel::code::*;
    pub(super) use hirsel_rt_kernel::foreign::*;
    pub(super) use hirsel_rt_kernel::glue::*;
    pub(super) use hirsel_rt_kernel::isolate::*;
    pub(super) use hirsel_rt_kernel::latest::*;
    pub(super) use hirsel_rt_kernel::object_abi::*;
    pub(super) use hirsel_rt_kernel::posted::*;
    pub(super) use hirsel_rt_kernel::prof_join::{
        hirsel_core_prof_count, hirsel_core_prof_link, hirsel_core_prof_mark,
        hirsel_core_prof_unit_state,
    };
    pub(super) use hirsel_rt_kernel::shared::*;
    pub(super) use hirsel_rt_kernel::stack::*;
    pub(super) use hirsel_rt_kernel::steps::*;
    pub(super) use hirsel_rt_kernel::tasks::frame::*;
    pub(super) use hirsel_rt_kernel::tasks::*;
    pub(super) use hirsel_rt_kernel::telemetry::{
        hirsel_core_telemetry_add, hirsel_core_telemetry_cell, hirsel_core_telemetry_close,
        hirsel_core_telemetry_drain, hirsel_core_telemetry_emit, hirsel_core_telemetry_open,
    };
    pub(super) use hirsel_rt_kernel::units_lang::*;
    pub(super) use libc::memcmp as bcmp;
    pub(super) use libc::{memcmp, memcpy, memmove, memset};

    #[expect(unsafe_code, reason = "libc declarations for the native linker")]
    unsafe extern "C" {
        pub(super) fn bzero(dest: *mut libc::c_void, len: libc::size_t);
        pub(super) fn round(value: f64) -> f64;
        pub(super) fn roundf(value: f32) -> f32;
    }
}

macro_rules! address {
    (hirsel_core_law_observe) => {
        None
    };
    (hirsel_core_law_reach) => {
        None
    };
    (hirsel_core_law_reach_loop) => {
        None
    };
    (hirsel_core_law_witness) => {
        None
    };
    (hirsel_core_observe_charge) => {
        None
    };
    (hirsel_core_test_drop_trace) => {
        None
    };
    (hirsel_core_test_inline_admission) => {
        None
    };
    (hirsel_core_test_probe_admission) => {
        None
    };
    (hirsel_core_cause_owner) => {
        Some((&raw const hirsel_rt_kernel::cause_data::hirsel_core_cause_owner).cast())
    };
    (hirsel_core_isa_level) => {{
        #[cfg(target_arch = "x86_64")]
        {
            Some((&raw const crate::isa::hirsel_core_isa_level).cast())
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            None
        }
    }};
    ($symbol:ident) => {
        Some(functions::$symbol as *const ())
    };
}

macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        $(pub const $symbol: Option<*const ()> = address!($symbol);)*
    };
}
hirsel_core_ids::native_imports!(addresses);
