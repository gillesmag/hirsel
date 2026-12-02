use hirsel_core_ir::{Callee, Module, RtOp};

pub(super) fn uses(module: &Module, operation: impl Fn(&RtOp) -> bool) -> bool {
    module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .flat_map(|body| &body.calls)
        .any(|call| matches!(&call.callee, Callee::Runtime(op) if operation(op)))
}

/// Match the native launcher's entry selection for a module that spawns units.
pub(super) fn main(module: &Module) -> &'static str {
    if uses(module, |op| matches!(op, RtOp::SpawnUnit { .. })) {
        "extern int hirsel_core_test_launch_units(int (*)(void));\nint main(void) { return hirsel_core_test_launch_units(run_cases); }\n"
    } else {
        "int main(void) { return run_cases(); }\n"
    }
}
