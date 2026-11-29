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
            Some((&raw const hirsel_core_rt::isa::hirsel_core_isa_level).cast::<u8>())
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            None
        }
    }};
    // rustc emits calls to these libc functions in the same codegen unit.
    // Declaring one as a data symbol conflicts with its function declaration.
    (memcmp) => {
        Some(libc::memcmp as *const u8)
    };
    (memcpy) => {
        Some(libc::memcpy as *const u8)
    };
    (memmove) => {
        Some(libc::memmove as *const u8)
    };
    (memset) => {
        Some(libc::memset as *const u8)
    };
    (round) => {{
        unsafe extern "C" {
            fn round(value: f64) -> f64;
        }
        Some(round as *const u8)
    }};
    (roundf) => {{
        unsafe extern "C" {
            fn roundf(value: f32) -> f32;
        }
        Some(roundf as *const u8)
    }};
    ($symbol:ident) => {{
        unsafe extern "C" {
            static $symbol: u8;
        }
        Some(&raw const $symbol)
    }};
}
pub(crate) use address;
