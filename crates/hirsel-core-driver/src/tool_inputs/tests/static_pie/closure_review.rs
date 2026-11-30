//! Exercise every reviewed native closure through the same admission and link
//! that ordinary images use. The syscall trace captures temporary RX regions
//! that would be absent from a single snapshot after initialization.
use super::*;
use crate::foreign_archive::LinkArchives;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::release_recipe::{ForeignCode, ForeignLeaf, ObjectRef};
use hirsel_core_layout::OutputKind;
use std::io::Write;

#[test]
#[ignore = "requires the installed Linux link kit, strace and openat2"]
fn audited_closures_match_traced_launch() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let input = |name| {
        root.join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let target = crate::host::HOST_TARGET;
    let runtime = input(match target {
        Target::X86_64Linux => "HIRSEL_SHIPPED_X86_RUNTIME",
        Target::Aarch64Linux => "HIRSEL_ARM_RUNTIME",
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => unreachable!(),
    });
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path();
    let kit = input("HIRSEL_LINK_KIT");
    let llvm = input("LLVM_SYS_231_PREFIX").join("bin");
    let clang = llvm.join("clang");
    let linker = std::fs::read(kit.join("ld.lld")).unwrap();
    let installed = install_recipe(&kit, &linker, &llvm, target.triple(), prefix).unwrap();
    let (tools, recipe) =
        installed_toolchain(&prefix.join(installed), target.triple(), &runtime).unwrap();
    let runtime_key = tools.runtime;
    for review in crate::foreign_archive::late_load::reviewed_pins(target.triple()) {
        let (archive, module, symbols, source) = match review {
            "8cf28137f7cca16f2d5dd8f1dec8b08b0690cce125e8b5891cb64029c20eef04" => (
                "ffi_laws/libffi_laws.a",
                "ffi_laws@1/native",
                "hfl_",
                include_str!("foreign_wait.c"),
            ),
            "80f9e1f8c16c39dcca9fc65fae993adf0c8999d0b14e26f6a3e299d3800ea383" => (
                "sqlite/libhirsel_sqlite.a",
                "sqlite@1/native",
                "hsq_",
                include_str!("foreign_sql.c"),
            ),
            pin => panic!("reviewed closure {pin} lacks a launch probe"),
        };
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../core/programs")
                .join(archive),
        )
        .unwrap();
        let object = ObjectRef {
            hash: crate::code_store::ObjectKind::ForeignArchive.hash(&bytes),
            len: bytes.len() as u64,
        };
        assert_eq!(object.hash.to_string(), review);
        let mut archives = LinkArchives::default();
        let leaf = ForeignLeaf {
            module: DefPath::from_full(module).unwrap(),
            symbols: symbols.into(),
            code: ForeignCode::Native(Vec::new()),
            functions: vec![],
        };
        archives
            .admit(
                object,
                &leaf,
                target.triple(),
                Some(archive),
                &Debit::unlimited(),
                || Ok(bytes),
            )
            .unwrap();
        let audit = serde_json::to_value(archives.closure_audits().collect::<Vec<_>>()).unwrap();
        let [row] = &audit.as_array().unwrap()[..] else {
            panic!("missing FFI-3 audit")
        };
        let requirements = &row["review"];
        assert_eq!(requirements["archive"], review);
        assert_eq!(requirements["target"], target.triple());
        assert_eq!(
            requirements["link_closure"],
            crate::foreign_archive::late_load::link_closure(recipe.identity, runtime_key)
                .to_string()
        );
        for category in [
            "direct_loads",
            "transitive_loads",
            "indirect_loads",
            "executable_allocations",
        ] {
            assert!(
                requirements[category].as_array().unwrap().is_empty(),
                "{category}"
            );
        }
        let selected = archives.link_recipe(&recipe, runtime_key, OutputKind::Executable);
        assert_eq!(
            selected.identity,
            recipe.identity,
            "pin {review}, selected closure {}",
            crate::foreign_archive::late_load::link_closure(recipe.identity, runtime_key)
        );
        assert_ne!(
            archives
                .link_recipe(&recipe, ContentHash::default(), OutputKind::Executable)
                .identity,
            recipe.identity
        );
        let probe = prefix.join("foreign-probe.c");
        let obj = probe.with_extension("o");
        std::fs::write(&probe, source).unwrap();
        crate::native::command(
            Command::new(&clang)
                .args(["-O2", "-fPIC", "-c"])
                .arg(&probe)
                .arg("-o")
                .arg(&obj),
        )
        .unwrap();
        let mut inputs = vec![obj];
        archives
            .append_link_inputs(&mut inputs, &[], &runtime, selected)
            .unwrap();
        inputs.push(runtime.to_owned());
        let exe = prefix.join("foreign-probe");
        crate::native::direct_link(selected, &inputs, None, &exe, false, false, false).unwrap();
        let trace = prefix.join("foreign.strace");
        let mut traced = Command::new("strace")
            .args([
                "-f",
                "-qq",
                "-e",
                "trace=%file,mmap,mprotect,pkey_mprotect,shmat,memfd_create",
                "-o",
            ])
            .arg(&trace)
            .arg(&exe)
            .current_dir(prefix)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(traced.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        traced.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert!(traced.wait().unwrap().success());
        let trace = std::fs::read_to_string(trace).unwrap();
        assert!(trace.contains("execve("));
        assert!(
            trace.contains("mprotect("),
            "missing protection events in trace"
        );
        if symbols == "hsq_" {
            assert!(
                trace
                    .lines()
                    .any(|l| l.contains("trace.db-shm") && l.contains("openat2("))
            );
            assert!(
                trace
                    .lines()
                    .any(|l| l.contains("PROT_READ|PROT_WRITE, MAP_SHARED"))
            );
        }
        for line in trace.lines() {
            assert!(
                !line.contains("PROT_EXEC") && !line.contains("SHM_EXEC"),
                "{line}"
            );
        }
    }
}
