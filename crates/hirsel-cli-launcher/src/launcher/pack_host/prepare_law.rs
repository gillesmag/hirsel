use super::super::session::{HostCommand, HostReply};
use super::retirement_law::reply;
use super::*;
use crate::launcher::spawn::layout::PackedPrepare;
use hirsel_core_ids::hex;
use std::fs;
use std::io::{Seek, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::process::Command;

pub(super) struct Candidate {
    code: PathBuf,
    root: hirsel_core_ir::release_recipe::ObjectRef,
    module: PathBuf,
    digest: ContentHash,
}

impl Candidate {
    pub(super) fn read(
        code: PathBuf,
        root: hirsel_core_ir::release_recipe::ObjectRef,
        module: PathBuf,
    ) -> Self {
        let digest = hirsel_mod::digest(&fs::read(&module).unwrap());
        Self {
            code,
            root,
            module,
            digest,
        }
    }

    fn run(&self, allowance: u64, export: &Path, attempt: &[u8; 16]) -> i32 {
        let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(std::env::var_os("HIRSEL_PACK_HOST_TEST_HELPER").unwrap())
            .canonicalize()
            .unwrap();
        let decoded_limit =
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
        let mut command = Command::new(helper);
        command
            .arg("--prepare")
            .arg(&self.code)
            .arg(self.root.hash.to_string())
            .arg(self.root.len.to_string())
            .arg(decoded_limit.to_string())
            .arg(&self.module)
            .arg(hex::encode(&self.digest.0))
            .arg(allowance.to_string())
            .arg(export)
            .arg(hex::encode(attempt))
            .args(["0", "0"]);
        let (control, _launcher) = UnixStream::pair().unwrap();
        let mut fates = tempfile::tempfile().unwrap();
        // Fates with no default and an empty entries list.
        fates.write_all(&[0; 8]).unwrap();
        fates.rewind().unwrap();
        let diagnostics = tempfile::tempfile().unwrap();
        let null = fs::File::options().write(true).open("/dev/null").unwrap();
        let child = super::super::spawn::start(
            &command,
            export,
            vec![
                (fates.into(), PackedPrepare::Stdin),
                (null.into(), PackedPrepare::Stdout),
                (
                    diagnostics.as_fd().try_clone_to_owned().unwrap(),
                    PackedPrepare::Stderr,
                ),
                (control.into(), PackedPrepare::Control),
            ],
            None,
            false,
        )
        .unwrap();
        let status = super::super::wait_pid(child.pid()).unwrap();
        if !matches!(status.code(), Some(0 | 1)) {
            let mut diagnostics = diagnostics;
            diagnostics.rewind().unwrap();
            let mut text = String::new();
            io::Read::read_to_string(&mut diagnostics, &mut text).unwrap();
            panic!("Prepare exited {status}: {text}");
        }
        status.code().unwrap()
    }
}

pub(super) fn migration_failure_and_retry(
    life: &mut UnixStream,
    scratch: &Path,
    allowance: u64,
    activation: u64,
    refused: Candidate,
    retry: Candidate,
) {
    let exported = |life: &mut UnixStream, attempt: [u8; 16]| {
        let request = HostCommand::Export(attempt.to_vec(), false);
        write_message(life, &request.encode(), &[]).unwrap();
        match reply(life) {
            HostReply::Exported(head, name) if head == activation => scratch.join(name),
            other => panic!("missing predecessor export: {other:?}"),
        }
    };
    let failed = [1; 16];
    let export = exported(life, failed);
    assert_eq!(retry.run(allowance, &export, &[2; 16]), 1);
    assert!(!export.join("PREPARED").exists());
    assert!(!export.join("TRIGGERS").exists());
    assert_eq!(refused.run(allowance, &export, &failed), 1);
    assert!(!export.join("PREPARED").exists());
    assert!(!export.join("TRIGGERS").exists());
    write_message(
        life,
        &HostCommand::Abort(failed.to_vec(), None).encode(),
        &[],
    )
    .unwrap();
    assert_eq!(reply(life), HostReply::Aborted);

    let next = [3; 16];
    let export = exported(life, next);
    assert_eq!(retry.run(allowance, &export, &next), 0);
    // No pending triggers and no unmatched fates in this predecessor.
    assert_eq!(fs::read(export.join("TRIGGERS")).unwrap(), [0; 8]);
    assert!(export.join("PREPARED").is_file());
    write_message(life, &HostCommand::Abort(next.to_vec(), None).encode(), &[]).unwrap();
    assert_eq!(reply(life), HostReply::Aborted);
}
