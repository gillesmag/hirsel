use crate::rows;

/// Constant evaluation rejects a data address used as a function pointer, even
/// when both have the same machine representation after linking.
#[test]
fn pack_rows_preserve_function_and_data_addresses() {
    use hirsel_core_rt::pack_rows;

    macro_rules! expected {
        (hirsel_core_cause_owner) => {
            Some((&raw const hirsel_rt_kernel::cause_data::hirsel_core_cause_owner).addr())
        };
        (hirsel_core_isa_level) => {{
            #[cfg(target_arch = "x86_64")]
            let address = Some((&raw const hirsel_core_rt::isa::hirsel_core_isa_level).addr());
            #[cfg(not(target_arch = "x86_64"))]
            let address = None;
            address
        }};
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
        ($symbol:ident) => {{
            // SAFETY: only a function pointer is valid here. The compiler
            // checks its provenance in the constant. We never call it.
            const FUNCTION: unsafe extern "C" fn() =
                unsafe { std::mem::transmute(pack_rows::$symbol.unwrap()) };
            Some(FUNCTION as usize)
        }};
    }
    macro_rules! check {
        ($($symbol:ident $class:ident $($authority:ident)?,)*) => {{
            let expected = [$(expected!($symbol)),*];
            for (index, address) in expected.into_iter().enumerate() {
                assert_eq!(rows::address(index as u32), address, "{}", hirsel_mod::ROWS[index].0);
            }
        }};
    }
    hirsel_core_ids::native_imports!(check);
}
