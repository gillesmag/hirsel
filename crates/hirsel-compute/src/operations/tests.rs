use super::*;
use hirsel_core_ir::{HostOp, TypeId};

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

#[test]
fn compute_refuses_non_pure_host_task_and_data_operations() {
    let item = TypeId(0);
    for op in [
        RtOp::DataDecode {
            witness: item,
            bytes: item,
            output: item,
        },
        RtOp::Host(HostOp::ScheduleSframeSealer),
        RtOp::Host(HostOp::ScheduleOpener),
        RtOp::Host(HostOp::SecretDeriveHmac),
        RtOp::Host(HostOp::SecretDeriveArgon2id),
        RtOp::Host(HostOp::ScheduleImportSframe),
        RtOp::Host(HostOp::Random),
        RtOp::Host(HostOp::SecretJwsHmacVerify),
        RtOp::ChannelNew { item },
        RtOp::TrySend { item },
        RtOp::LatestNew { item },
        RtOp::SharedNew { item },
        RtOp::SharedShare { item },
        RtOp::SharedRelease { item },
    ] {
        assert_eq!(
            runtime(op).err().unwrap(),
            format!("unavailable runtime operation {op:?}")
        );
    }
}
