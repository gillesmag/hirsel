use super::*;
use hirsel_core_ir::HostOp;

#[test]
fn compute_refuses_staged_compiler_socket_operations() {
    for op in [
        HostOp::CompilerLibraryPipe,
        HostOp::CompilerCheckLibraryInput,
    ] {
        assert_eq!(
            runtime(RtOp::Host(op)).err().unwrap(),
            format!("unavailable runtime operation {:?}", RtOp::Host(op))
        );
    }
}
