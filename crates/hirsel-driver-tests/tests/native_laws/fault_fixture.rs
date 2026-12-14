use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn run<T>(
    command: &mut Command,
    operands: &[&str],
    capture: impl FnOnce(&mut Command) -> T,
) -> T {
    static NONCE: AtomicU64 = AtomicU64::new(1);
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let mut plan = b"HFL1".to_vec();
    plan.extend(nonce.to_le_bytes());
    plan.extend([14, 15, 1, 0]);
    assert!(operands.len() <= 4);
    let mut payload = vec![operands.len().try_into().unwrap()];
    for operand in operands {
        assert!((1..128).contains(&operand.len()) && !operand.as_bytes().contains(&0));
        payload.push(operand.len().try_into().unwrap());
        payload.extend_from_slice(operand.as_bytes());
    }
    let (mut controller, subject) = UnixStream::pair().unwrap();
    controller.write_all(&plan).unwrap();
    controller.write_all(&payload).unwrap();
    controller.shutdown(std::net::Shutdown::Write).unwrap();
    let fd = subject.as_raw_fd();
    command.arg(format!("--hirsel-fault-fixture={fd}"));
    // SAFETY: this changes only the child's descriptor flags. The open subject
    // remains live through spawn and the runtime takes ownership before entry.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let result = capture(command);
    drop(subject);
    let mut receipt = Vec::new();
    controller.read_to_end(&mut receipt).unwrap();
    assert_eq!(receipt, [&[0, 1, 7][..], &plan].concat(), "{operands:?}");
    result
}

pub(super) fn installed_link(dir: &std::path::Path) -> hirsel_core_driver::native::Link {
    let kit = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_FAULT_LINK_KIT").expect("ordinary native link kit"));
    hirsel_core_driver::test_fixtures::installed_fixture_link(&kit, &dir.join("kit")).unwrap()
}

pub(super) fn qualify_link(image: &std::path::Path) {
    use hirsel_core_layout::Target;
    let machine = match crate::host::HOST_TARGET {
        Target::Aarch64Linux => object::elf::EM_AARCH64,
        Target::X86_64Linux => object::elf::EM_X86_64,
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => return,
    };
    hirsel_core_driver::test_fixtures::check_static_pie(image, machine, false);
}
