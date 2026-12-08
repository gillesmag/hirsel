//! The same-build NoFolder construction table. The typed sink in
//! `core::sink::native` is its only caller; handles never outlive the
//! context that owns them.
use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::rc::Rc;

pub(crate) type Raw = *mut c_void;
#[repr(C)]
pub(crate) struct Output {
    data: *mut u8,
    len: usize,
    failed: u8,
}
impl Default for Output {
    fn default() -> Self {
        Self {
            data: std::ptr::null_mut(),
            len: 0,
            failed: 0,
        }
    }
}
#[repr(C)]
pub(crate) struct CleanupPlan {
    name: *const u8,
    len: usize,
    layout: [u8; 32],
}
/// Mirrors `HirselLlvmBuilderApi` in bridge/builder.h field for field.
#[repr(C)]
pub(crate) struct Api {
    pub context_new: unsafe extern "C" fn(u8) -> Raw,
    pub context_drop: unsafe extern "C" fn(Raw),
    pub unit_new: unsafe extern "C" fn(Raw, *const c_char, usize) -> Raw,
    pub unit_drop: unsafe extern "C" fn(Raw),
    pub unit_take: unsafe extern "C" fn(Raw, *mut Output) -> Raw,
    pub module_drop: unsafe extern "C" fn(Raw),
    pub print: unsafe extern "C" fn(Raw, *mut Output),
    pub print_text: unsafe extern "C" fn(*const c_char, usize, u8, *mut Output),
    pub integer_type: unsafe extern "C" fn(Raw, u32) -> Raw,
    pub float_type: unsafe extern "C" fn(Raw, u32) -> Raw,
    pub pointer_type: unsafe extern "C" fn(Raw) -> Raw,
    pub void_type: unsafe extern "C" fn(Raw) -> Raw,
    pub metadata_type: unsafe extern "C" fn(Raw) -> Raw,
    pub array_type: unsafe extern "C" fn(Raw, u64) -> Raw,
    pub vector_type: unsafe extern "C" fn(Raw, u32) -> Raw,
    pub struct_type: unsafe extern "C" fn(Raw, *const Raw, usize, u8) -> Raw,
    pub integer: unsafe extern "C" fn(Raw, u64, u64) -> Raw,
    pub poison: unsafe extern "C" fn(Raw) -> Raw,
    pub zero: unsafe extern "C" fn(Raw) -> Raw,
    pub constant_cast: unsafe extern "C" fn(u32, Raw, Raw) -> Raw,
    pub constant_add: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub constant_sub: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub constant_struct: unsafe extern "C" fn(Raw, *const Raw, usize, u8) -> Raw,
    pub constant_bytes: unsafe extern "C" fn(Raw, *const u8, usize) -> Raw,
    pub global_ref: unsafe extern "C" fn(Raw, *const c_char, usize) -> Raw,
    pub global: unsafe extern "C" fn(
        Raw,
        *const c_char,
        usize,
        Raw,
        Raw,
        u32,
        u8,
        u8,
        u32,
        u8,
        *const c_char,
        usize,
    ),
    pub function:
        unsafe extern "C" fn(Raw, *const c_char, usize, Raw, *const Raw, usize, u32) -> Raw,
    pub attribute: unsafe extern "C" fn(Raw, Raw, u32, u32, Raw, u64),
    pub string_attribute:
        unsafe extern "C" fn(Raw, Raw, *const c_char, usize, *const c_char, usize),
    pub finish_declaration: unsafe extern "C" fn(Raw),
    pub subprogram: unsafe extern "C" fn(Raw, Raw),
    pub begin_body: unsafe extern "C" fn(Raw, Raw),
    pub parameter: unsafe extern "C" fn(Raw, u32) -> Raw,
    pub set_name: unsafe extern "C" fn(Raw, *const c_char, usize),
    pub block: unsafe extern "C" fn(Raw, *const c_char, usize) -> Raw,
    pub begin_block: unsafe extern "C" fn(Raw, Raw),
    pub block_placed: unsafe extern "C" fn(Raw) -> u8,
    pub placeholder: unsafe extern "C" fn(Raw) -> Raw,
    pub replace: unsafe extern "C" fn(Raw, Raw),
    pub alloca: unsafe extern "C" fn(Raw, Raw, u32) -> Raw,
    pub binary: unsafe extern "C" fn(Raw, u32, Raw, Raw) -> Raw,
    pub cast: unsafe extern "C" fn(Raw, u32, Raw, Raw) -> Raw,
    pub compare: unsafe extern "C" fn(Raw, u32, Raw, Raw) -> Raw,
    pub select: unsafe extern "C" fn(Raw, Raw, Raw, Raw) -> Raw,
    pub fneg: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub load: unsafe extern "C" fn(Raw, Raw, Raw, u32, u32) -> Raw,
    pub store: unsafe extern "C" fn(Raw, Raw, Raw, u32, u32) -> Raw,
    pub gep: unsafe extern "C" fn(Raw, Raw, Raw, Raw, u8) -> Raw,
    pub extract: unsafe extern "C" fn(Raw, Raw, u32) -> Raw,
    pub insert: unsafe extern "C" fn(Raw, Raw, Raw, u32) -> Raw,
    pub phi: unsafe extern "C" fn(Raw, Raw, *const Raw, *const Raw, usize) -> Raw,
    pub call: unsafe extern "C" fn(Raw, Raw, *const Raw, usize, Raw, *const Raw, usize, u8) -> Raw,
    pub atomic_rmw: unsafe extern "C" fn(Raw, u32, Raw, Raw, u32) -> Raw,
    pub fence: unsafe extern "C" fn(Raw, u32) -> Raw,
    pub branch: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub conditional: unsafe extern "C" fn(Raw, Raw, Raw, Raw) -> Raw,
    pub switch_value: unsafe extern "C" fn(Raw, Raw, Raw, *const Raw, *const Raw, usize) -> Raw,
    pub return_value: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub unreachable: unsafe extern "C" fn(Raw) -> Raw,
    pub module_asm: unsafe extern "C" fn(Raw, *const c_char, usize),
    pub metadata_ref: unsafe extern "C" fn(Raw, usize) -> Raw,
    pub metadata_string: unsafe extern "C" fn(Raw, *const c_char, usize) -> Raw,
    pub metadata_integer: unsafe extern "C" fn(Raw, u32, u64) -> Raw,
    pub metadata_tuple: unsafe extern "C" fn(Raw, *const Raw, usize, u8) -> Raw,
    pub metadata_bind: unsafe extern "C" fn(Raw, usize, Raw),
    pub named_metadata: unsafe extern "C" fn(Raw, *const c_char, usize, *const Raw, usize),
    pub attach: unsafe extern "C" fn(Raw, Raw, u32, Raw),
    pub location: unsafe extern "C" fn(Raw, Raw, Raw),
    pub metadata_value: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub di_file: unsafe extern "C" fn(Raw, *const c_char, usize) -> Raw,
    pub di_compile_unit: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub di_subroutine_type: unsafe extern "C" fn(Raw, Raw) -> Raw,
    pub di_subprogram:
        unsafe extern "C" fn(Raw, *const c_char, usize, *const c_char, usize, Raw, Raw, Raw) -> Raw,
    pub di_location: unsafe extern "C" fn(Raw, u32, u32, Raw) -> Raw,
    pub di_lexical_block_file: unsafe extern "C" fn(Raw, Raw, Raw) -> Raw,
    pub shuffle: unsafe extern "C" fn(Raw, Raw, Raw, *const i32, usize) -> Raw,
    pub extract_element: unsafe extern "C" fn(Raw, Raw, u32) -> Raw,
    pub insert_element: unsafe extern "C" fn(Raw, Raw, Raw, u32) -> Raw,
    pub unit_forward: unsafe extern "C" fn(Raw, *mut Output),
    pub end_body: unsafe extern "C" fn(Raw),
    pub used: unsafe extern "C" fn(Raw, *const Raw, usize),
    pub module_print: unsafe extern "C" fn(Raw, *mut Output),
    pub cleanup_names:
        unsafe extern "C" fn(Raw, *const c_char, usize, *const CleanupPlan, usize, *mut Output),
    pub cleanup_definition: unsafe extern "C" fn(Raw, *const u8) -> Raw,
    pub import_cleanup: unsafe extern "C" fn(Raw, *const u8),
    pub preserve_most: unsafe extern "C" fn(Raw),
}

pub(crate) struct Context {
    pub(crate) anonymous_locals: bool,
    raw: Raw,
    pub(crate) api: &'static Api,
}
impl Context {
    pub fn new() -> Result<Self, String> {
        Self::with_anonymous_locals(false)
    }
    pub fn with_anonymous_locals(anonymous_locals: bool) -> Result<Self, String> {
        let api = crate::loader::construction_api()?;
        // SAFETY: this function table comes from the embedded same-build component.
        let raw = unsafe { (api.context_new)(u8::from(anonymous_locals)) };
        Ok(Self {
            raw,
            api,
            anonymous_locals,
        })
    }
    /// A fresh unit whose module identifier is the parser's, "hirsel-core".
    pub fn unit(&self) -> Raw {
        // SAFETY: the context outlives the unit; callers own and free it.
        unsafe { (self.api.unit_new)(self.raw, c"hirsel-core".as_ptr(), 11) }
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: every unit and module borrowing this context is gone: units
        // are owned by sinks that borrow it, modules hold an Rc to it.
        unsafe { (self.api.context_drop)(self.raw) }
    }
}

/// A module built in a context retained until the destination loader consumes
/// the module handle.
pub(crate) struct NativeModule {
    pub(crate) cleanup_plans: std::collections::HashMap<String, hirsel_core_ids::ContentHash>,
    context: Rc<Context>,
    raw: Raw,
    consumed: Cell<bool>,
}
impl NativeModule {
    pub(crate) fn new(context: Rc<Context>, raw: Raw) -> Self {
        Self {
            context,
            raw,
            cleanup_plans: Default::default(),
            consumed: Cell::new(false),
        }
    }
    /// Name each cleanup definition by its lowered graph and coalesce equal roots.
    pub(crate) fn share_cleanup(
        &mut self,
        target: hirsel_core_layout::Target,
    ) -> Vec<hirsel_core_ids::ContentHash> {
        let triple = target.triple();
        let plans: Vec<_> = self
            .cleanup_plans
            .iter()
            .map(|(name, layout)| CleanupPlan {
                name: name.as_ptr(),
                len: name.len(),
                layout: layout.0,
            })
            .collect();
        let mut out = Output::default();
        // SAFETY: this module owns its handle and the bridge borrows the target bytes.
        unsafe {
            (self.context.api.cleanup_names)(
                self.raw,
                triple.as_ptr().cast(),
                triple.len(),
                plans.as_ptr(),
                plans.len(),
                &mut out,
            )
        };
        output_bytes(out)
            .0
            .chunks_exact(32)
            .map(|bytes| hirsel_core_ids::ContentHash(bytes.try_into().unwrap()))
            .collect()
    }
    pub(crate) fn extract_cleanup(
        &mut self,
        target: hirsel_core_layout::Target,
        profile: hirsel_core_ids::CodegenProfile,
        cache: &mut dyn hirsel_core_ir::source::CleanupObjects,
    ) -> Result<(), String> {
        for key in self.share_cleanup(target) {
            cache.require(key, &mut || {
                // SAFETY: the key names a definition returned by this module.
                // Its clone belongs to the same context and is consumed by codegen.
                let raw =
                    unsafe { (self.context.api.cleanup_definition)(self.raw, key.0.as_ptr()) };
                crate::loader::compile_module(Self::new(self.context.clone(), raw), profile, target)
            })?;
            // SAFETY: the stored object now provides this definition at link time.
            unsafe { (self.context.api.import_cleanup)(self.raw, key.0.as_ptr()) };
        }
        Ok(())
    }
    pub(crate) fn raw(&self) -> Raw {
        self.raw
    }
    pub(crate) fn consume(&self) {
        self.consumed.set(true);
    }
    /// The module exactly as LLVM prints it before optimisation.
    pub(crate) fn print(&self) -> Result<String, String> {
        let mut out = Output::default();
        // SAFETY: the live module is read through the synchronous print.
        unsafe { (self.context.api.module_print)(self.raw, &mut out) };
        output(out)
    }
}
impl Drop for NativeModule {
    fn drop(&mut self) {
        if !self.consumed.get() {
            // SAFETY: the handle was created by this same-build component and
            // remains exclusively owned by this wrapper.
            unsafe { (self.context.api.module_drop)(self.raw) }
        }
    }
}
/// The printed module of LLVM text parsed in its own fresh context.
pub(crate) fn print_text(text: &str, anonymous: bool) -> Result<String, String> {
    let api = crate::loader::construction_api()?;
    let mut out = Output::default();
    // SAFETY: text stays borrowed for the synchronous parser/printer call.
    unsafe { (api.print_text)(text.as_ptr().cast(), text.len(), anonymous.into(), &mut out) };
    output(out)
}
pub(crate) fn output_bytes(out: Output) -> (Vec<u8>, bool) {
    if out.data.is_null() {
        return (b"LLVM builder returned no output".to_vec(), true);
    }
    let bytes = if out.len == 0 {
        Vec::new()
    } else {
        // SAFETY: `out.data` is non-null and owns `out.len` bytes from the component.
        unsafe { std::slice::from_raw_parts(out.data, out.len).to_vec() }
    };
    // SAFETY: the paired allocator is the component's malloc/free ABI.
    unsafe { crate::loader::free_construction_output(out.data) };
    (bytes, out.failed != 0)
}
pub(crate) fn output(out: Output) -> Result<String, String> {
    let (bytes, failed) = output_bytes(out);
    let text = String::from_utf8(bytes).expect("LLVM prints UTF-8");
    if failed { Err(text) } else { Ok(text) }
}

#[cfg(test)]
mod tests {
    const CHILD: &str = "HIRSEL_LLVM_OUT_OF_MEMORY_CHILD";
    const RELEASE_JOBS: &str = "HIRSEL_LLVM_RELEASE_MEMORY_CHILD";

    // LLVM copies a 1 GiB metadata string past a 256 MiB limit. The source is
    // a read-only anonymous mapping, which the data limit does not count, so
    // only LLVM's own copy can reach the limit.
    #[test]
    fn llvm_out_of_memory_child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let context = super::Context::new().unwrap();
        let unit = context.unit();
        let len = 1 << 30;
        // SAFETY: a fresh private mapping, read as zero bytes and never freed.
        let text = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        assert_ne!(text, libc::MAP_FAILED);
        // SAFETY: the unit is live and the mapping spans `len` bytes.
        unsafe { (context.api.metadata_string)(unit, text.cast(), len) };
        unreachable!("LLVM copied 1 GiB under a 256 MiB limit");
    }

    #[test]
    fn an_llvm_allocation_past_the_limit_ends_the_process_with_the_guard_message() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "construction::tests::llvm_out_of_memory_child",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("HIRSEL_MEMORY_LIMIT", "256M")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(hirsel_guard::EXIT_STATUS),
            "{stderr}"
        );
        assert!(
            stderr.contains(
                "hirsel: memory limit 256M reached (HIRSEL_MEMORY_LIMIT); LLVM failed to allocate"
            ),
            "{stderr}"
        );
    }

    #[test]
    fn release_parts_under_data_limit_child() {
        use std::fmt::Write as _;

        let Ok(jobs) = std::env::var(RELEASE_JOBS) else {
            return;
        };
        let jobs = jobs.parse().unwrap();
        let target = hirsel_core_layout::Target::X86_64Linux;
        let payload = "A".repeat(8 << 20);
        let mut ir = format!(
            "@data = private constant [{} x i8] c\"{payload}\"\n",
            payload.len()
        );
        drop(payload);
        let exports: Vec<_> = (0..64).map(|i| format!("entry{i}")).collect();
        for (i, name) in exports.iter().enumerate() {
            if i < 2 {
                writeln!(ir, "define ptr @{name}() {{ ret ptr @data }}").unwrap();
            } else {
                writeln!(ir, "define i32 @{name}() {{ ret i32 {i} }}").unwrap();
            }
        }
        let program = crate::emit_program_parts(
            &[crate::Unit::Text(&ir)],
            &exports,
            target,
            1,
            &mut crate::Unheld,
            crate::Lend::Lend {
                limit: 0,
                namespace: crate::LENT_NAMESPACE,
            },
        )
        .unwrap();
        drop(ir);
        assert_eq!(program.deferred.len(), exports.len());
        let codes: Vec<_> = program.deferred.iter().map(|p| p.code.as_slice()).collect();

        // Reproduce a release image that already holds most of its 4 GiB data
        // limit. The untouched mapping costs no resident memory. Both large
        // parts need to parse their 8 MiB constant, which cannot fit beside a
        // single 128 MiB worker stack in this remaining headroom.
        let used = hirsel_guard::data_used().expect("the host counts the data limit's memory");
        let reserve = (4usize << 30) - used as usize - (130 << 20);
        // SAFETY: a fresh, untouched anonymous mapping, unmapped below.
        let held = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                reserve,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(held, libc::MAP_FAILED);
        let objects = crate::generate_parts(&codes, target, jobs).unwrap();
        // SAFETY: this is the full range of the mapping above.
        assert_eq!(unsafe { libc::munmap(held, reserve) }, 0);
        assert_eq!(objects.len(), exports.len());
        assert_eq!(objects.iter().filter(|o| o.len() > (8 << 20)).count(), 2);
    }

    #[test]
    fn release_parts_finish_under_a_four_gib_data_limit_at_high_job_counts() {
        for jobs in ["32", "64"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "construction::tests::release_parts_under_data_limit_child",
                    "--exact",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(RELEASE_JOBS, jobs)
                .env("HIRSEL_MEMORY_LIMIT", "4G")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{jobs} jobs: {}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }

    #[test]
    fn output_bytes_handles_null_output_without_from_raw_parts_ub() {
        for out in [
            super::Output::default(),
            super::Output {
                data: std::ptr::null_mut(),
                len: 0,
                failed: 1,
            },
            super::Output {
                data: std::ptr::null_mut(),
                len: 8,
                failed: 0,
            },
        ] {
            let (bytes, failed) = super::output_bytes(out);
            assert!(failed, "null FFI output must fail safely");
            assert!(
                !bytes.is_empty(),
                "null FFI output must carry diagnostic text"
            );
        }
    }
}
