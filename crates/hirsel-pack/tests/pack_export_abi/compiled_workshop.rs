use super::*;
use hirsel_core_rt::entry::{self, OsConfig};
use hirsel_rt_kernel::{entry::Grant, process::View};

/// The OS launch owns the issuing designation and its provider through the guest call.
struct CompilerProcess(*mut entry::OsProcess);

impl CompilerProcess {
    fn new(worker: &Path) -> Self {
        let arg = format!("--hirsel-compiler-worker={}", worker.display());
        let view = View {
            data: arg.as_ptr(),
            len: arg.len(),
        };
        unsafe extern "C" fn resolve(name: View) -> u64 {
            // SAFETY: startup passes the pinned name from the configuration below.
            if unsafe { std::slice::from_raw_parts(name.data, name.len) } == b"bots" {
                secondary_loader().1
            } else {
                0
            }
        }
        let name = View {
            data: b"bots".as_ptr(),
            len: 4,
        };
        let loaders = entry::LoaderGrants {
            names: &name,
            len: 1,
            resolve,
        };
        let input = OsConfig {
            loaders: &loaders,
            args: &view,
            args_len: 1,
            grant_mask: (1 << entry::COMPILER) | (1 << entry::LOADER),
            root_limit: 1 << 20,
            stdout_fd: 1,
            stderr_fd: 2,
            // SAFETY: all remaining launch tables have zero lengths and null pointers.
            ..unsafe { std::mem::zeroed() }
        };
        // SAFETY: the constructor copies input before returning its owner.
        let opened = unsafe { entry::hirsel_core_os_process_new(&input) };
        assert!(
            !opened.process.is_null(),
            "Compiler startup errno {}",
            opened.error.code
        );
        Self(opened.process)
    }

    fn grant(&self, kind: u8) -> Grant {
        // SAFETY: the process owns the table and designation through the contained run.
        unsafe {
            let config = &*entry::hirsel_core_os_process_config(self.0);
            let grants = std::slice::from_raw_parts(config.capabilities, config.capabilities_len);
            *grants.iter().find(|g| g.kind == kind).unwrap()
        }
    }
}

impl Drop for CompilerProcess {
    fn drop(&mut self) {
        // SAFETY: the owner outlives the contained run and releases the process once.
        unsafe { entry::hirsel_core_os_process_free(self.0) };
    }
}

pub(super) fn exercise() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("compiler_workshop.hirsel");
    let release = publish_source(
        dir.path(),
        source,
        r#"Compiler, Loader("bots")"#,
        "cranelift",
    )
    .unwrap();
    let (_, issued) = secondary_loader();
    let bots = release
        .resolve_loader(1, |name| (name == "bots").then_some(issued))
        .unwrap();
    // The workshop has a Compiler provider. The brains run through the pure bots pool.
    use hirsel_mod::Class::{Metered, Provider, Pure, Task};
    let workshop = hirsel_pack::start(hirsel_pack::config(
        0,
        Mask::of(&[Pure, Metered, Task, Provider]),
        16 << 20,
        8 << 20,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    ))
    .unwrap();
    let bytes = module_image(dir.path(), "local/workshop", "exercise", "cranelift");
    let module = Module::parse(&bytes).unwrap();
    let export = module
        .entries()
        .find(|e| e.role == hirsel_mod::EntryRole::Callable)
        .unwrap();
    workshop.admit_module(&bytes).unwrap();
    let code = workshop
        .load_by_key(
            &module.header.key(),
            &export.identity,
            &export.signature,
            true,
            true,
        )
        .unwrap();
    let compiler = CompilerProcess::new(driver(dir.path()).get_program().as_ref());
    let pool = compiler.grant(entry::LOADER);
    assert_eq!(pool.handle, bots);
    // SAFETY: the exercise adapter accepts Compiler and Loader and returns a u64.
    let call: unsafe extern "C" fn(*mut Context, *mut u64, u64, u64) -> u8 =
        unsafe { std::mem::transmute(code.entry()) };
    let mut answer = 0;
    let status = run_with_grants(1 << 20, &[compiler.grant(entry::COMPILER), pool], |ctx| {
        // SAFETY: the caller owns the grants and code for the duration of this run.
        unsafe {
            call(
                ctx,
                &mut answer,
                entry::hirsel_core_entry_grant((*ctx).run, entry::COMPILER, 0),
                entry::hirsel_core_entry_grant((*ctx).run, entry::LOADER, 0),
            )
        }
    });
    assert_eq!((status, answer), (Ok(0), 43));
}
