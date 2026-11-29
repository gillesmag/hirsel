macro_rules! address {
    (hirsel_core_law_observe) => {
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
    (hirsel_core_isa_level) => {{
        #[cfg(target_arch = "x86_64")]
        {
            Some((&raw const hirsel_core_rt::isa::hirsel_core_isa_level).addr())
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            None
        }
    }};
    // rustc emits calls to these libc functions in the same codegen unit.
    // Declaring one as a data symbol conflicts with its function declaration.
    (memcmp) => {
        Some((libc::memcmp as *const ()).addr())
    };
    (memcpy) => {
        Some((libc::memcpy as *const ()).addr())
    };
    (memmove) => {
        Some((libc::memmove as *const ()).addr())
    };
    (memset) => {
        Some((libc::memset as *const ()).addr())
    };
    ($symbol:ident) => {{
        unsafe extern "C" {
            static $symbol: u8;
        }
        Some((&raw const $symbol).addr())
    }};
}
pub(crate) use address;
