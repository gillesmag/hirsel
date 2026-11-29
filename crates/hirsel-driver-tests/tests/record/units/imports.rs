use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::u4_replay;
use hirsel_driver_fixtures::tape_run;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;

const IMPORT_VERDICTS: &str = r#"
fn sealed(uses: String) -> Secret {
    let mut raw: Bytes = list.with_capacity(16)
    for _ in 0u64..16u64 { list.push(mut raw, 42) }
    result.unwrap(secret.seal(take raw, uses))
}

fn helper(take alias: Secret) -> Result[schedule.Schedule, Exit] {
    let spent = result.unwrap(schedule.import_sframe(Aes128GcmSha256_128, take alias))
    drop(take spent)
    let duplicate = sealed("sframe_import(send,4,2)")
    match schedule.import_sframe(Aes128GcmSha256_128, take duplicate) {
        Error((Spent, None)) => {},
        _ => { return Error(Exit(status: 3)) },
    }
    Ok(result.unwrap(schedule.quic_initial(Client, string.as_bytes("initial-dcid"))))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let send = sealed("sframe_import(send,4,2)")
    let registered = result.unwrap(schedule.import_sframe(Aes128GcmSha256_128, take send))
    drop(take registered)
    let retained = sealed("sframe_import(receive)")
    let alias = secret.share(retained)
    let child = result.unwrap(task.spawn_unit(tasks, bytes 65536, take alias, helper))
    let returned = result.unwrap(result.unwrap(task.join(take child)))
    match schedule.import_sframe(Aes128GcmSha256_128, take retained) {
        Error((Spent, Some(take back))) => { drop(take back) },
        _ => { return Error(Exit(status: 4)) },
    }
    let opener = result.unwrap(schedule.opener(returned, Initial))
    drop(take opener)
    drop(take returned)
    result.unwrap(stdout.write(out, "spent with custody"))
    Ok(())
}
"#;

/// TLS-8: join fixes the order in both live runs. The helper consumes the
/// shared bytes, and the root retains its holder on Spent even in root-only
/// replay. The helper's registry refusal consumes its distinct holder and
/// refunds admission. The next schedule is virtual, so its snapshot at the
/// helper's end identifies it by its charge ordinal.
#[test]
#[ignore = "explicit native integration target"]
fn tls8_import_verdict_and_custody_replay() {
    hirsel_test_platform::openat2_required::require();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(IMPORT_VERDICTS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("import-store-{backend:?}"));
        options.output = dir.path().join(format!("import-{backend:?}"));
        let program = product.build(&entry, &options).unwrap().executable;
        let tape = dir.path().join(format!("import-{backend:?}.tape"));
        for record in [None, Some(tape.as_path())] {
            let (code, out, err) = tape_run(&program, &[], record);
            assert_eq!(
                (code, out.as_str()),
                (Some(0), "spent with custody"),
                "{backend:?}, record={record:?}: {err}"
            );
        }
        for unit in [Some("root"), None] {
            let (code, out, err) = u4_replay(&program, &tape, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?}, unit={unit:?}"
            );
        }
    }
}
