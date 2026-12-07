//! Installed Store retain receiver. Candidate bytes end at CAC-2, before any
//! Store open or guest argument construction.
#![doc(hidden)]
// The host adapters reach the runtime through its link contracts.
extern crate hirsel_core_rt as _;
use hirsel_code_admission::publication::{AdmittedPublication, layout, protocol};
use hirsel_code_admission_host::admit_publication;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_layout::{abi_layout::NATIVE_PLAIN, charge};
use hirsel_pkg::publication_closure::Key;
use hirsel_rt_host::entry::OsConfig;
use hirsel_rt_host::entry::hirsel_core_entry_grant;
use hirsel_rt_host::entry::hirsel_core_os_run_with_units;
use hirsel_rt_host::os::hirsel_core_os_directory_ops;
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::object_abi::hirsel_core_alloc;
use hirsel_rt_kernel::object_abi::hirsel_core_free;
use hirsel_rt_kernel::process::Config;
use hirsel_rt_kernel::{
    entry::Requirement,
    process::{MainResult, View},
    provider::Buffer,
};
use protocol::Request;
use std::io::{self, Write};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};

use layout::Layout;

pub type Adapter =
    unsafe extern "C" fn(*mut Context, *mut u8, u64, u64, u64, u64, u64, bool, *const u8) -> u8;

struct Invocation<'a> {
    admitted: AdmittedPublication,
    room: u64,
    create: bool,
    adapter: Adapter,
    layout: &'a Layout,
    hold: Option<[u8; 24]>,
}

// The helper has exactly one launch. The process pins the pointer through the
// root task (and its parked frames) and joins before reading the hold.
static RUN: AtomicPtr<Invocation<'static>> = AtomicPtr::new(ptr::null_mut());

/// Run the private receiver in the single-purpose, statically linked helper.
///
/// # Safety
/// Only call at single-threaded process startup. The adapter and layout must
/// come from the same checked host link for the fixed Store retain signature.
/// The owner transfers the inherited Store directory descriptor at this call.
pub unsafe fn run(args: &[&str], adapter: Adapter, layout: &'static Layout) -> i32 {
    let Some(request) = Request::parse(args) else {
        diagnostic("invalid Store retain launch arguments");
        return 64;
    };
    let admitted = match admit_publication(
        request.compiler,
        io::stdin().lock(),
        request.root,
        &request.limits,
    ) {
        Ok(admitted) => admitted,
        Err(error) => {
            diagnostic(&format!("CAC-2: {error}"));
            return 65;
        }
    };
    let mut invocation = Invocation {
        admitted,
        room: request.room,
        create: request.create,
        adapter,
        layout,
        hold: None,
    };
    let directories = [view(hirsel_core_ids::launch::INHERITED_SLOT)];
    use GrantKind::{Clock, Dir, Random, Tasks};
    let requirements = [Dir, Clock, Random, Tasks].map(|kind| Requirement {
        kind: kind as u8,
        index: 0,
    });
    let names = ["from", "clock", "random", "tasks"].map(view);
    let config = OsConfig {
        root_limit: layout.root_limit,
        directories: directories.as_ptr(),
        directories_len: directories.len(),
        directory_ops: &hirsel_core_os_directory_ops,
        grant_mask: (1 << Clock as u8) | (1 << Random as u8) | (1 << Tasks as u8),
        stdout_fd: libc::STDOUT_FILENO,
        stderr_fd: libc::STDERR_FILENO,
        parameters: requirements.as_ptr(),
        parameters_len: requirements.len(),
        target: view(crate::host::target_triple()),
        ..OsConfig::default()
    };
    RUN.store(&raw mut invocation, Ordering::Release);
    // SAFETY: the process pins the grant declarations and invocation until
    // the pool joins the retain entry and its Store journal worker.
    let status = unsafe {
        hirsel_core_os_run_with_units(&config, names.as_ptr(), ptr::null(), enter, false)
    };
    RUN.store(ptr::null_mut(), Ordering::Release);
    if status != 0 {
        return i32::from(status);
    }
    let Some(hold) = invocation.hold else {
        return 74;
    };
    let mut out = hirsel_guard::output::stdout().lock();
    if out.write_all(&hold).and_then(|()| out.flush()).is_ok() {
        0
    } else {
        74
    }
}

fn view(text: &str) -> View {
    View {
        data: text.as_ptr(),
        len: text.len(),
    }
}

fn diagnostic(message: &str) {
    let _ = writeln!(hirsel_guard::output::stderr().lock(), "{message}");
}

unsafe extern "C" fn enter(
    context: *mut Context,
    config: *const Config,
    result: *mut MainResult,
) -> u8 {
    // SAFETY: run pins Invocation, and the runtime enters only one root.
    let invocation = unsafe { &mut *RUN.load(Ordering::Acquire) };
    let layout = invocation.layout;
    let mut heap = Heap {
        context,
        blocks: Vec::new(),
    };
    let built = heap
        .allocate(
            layout.result_size,
            layout.result_align,
            layout.result_charge,
            NATIVE_PLAIN,
        )
        .and_then(|result| {
            heap.argument(layout, &invocation.admitted)
                .map(|argument| (argument, result))
        });
    let Ok((argument, result_place)) = built else {
        diagnostic("Store retain argument exceeds the execution limit");
        // SAFETY: this is the runtime's distinct MainResult destination.
        unsafe {
            (*result).kind = 2;
            (*result).exit = 1;
        }
        return 0;
    };
    // SAFETY: this plan and the statically bound adapter share a checked
    // signature. All argument storage is initialized and remains frozen until
    // return, including across waits. The result place is separate.
    let failed = unsafe {
        let dir = hirsel_core_entry_grant(config, GrantKind::Dir as u8, 0);
        let clock = hirsel_core_entry_grant(config, GrantKind::Clock as u8, 0);
        let random = hirsel_core_entry_grant(config, GrantKind::Random as u8, 0);
        let tasks = hirsel_core_entry_grant(config, GrantKind::Tasks as u8, 0);
        (invocation.adapter)(
            context,
            result_place.as_ptr(),
            dir,
            clock,
            random,
            tasks,
            invocation.room,
            invocation.create,
            argument.as_ptr(),
        )
    };
    if failed != 0 {
        return failed;
    }
    // SAFETY: status zero initialized the fixed, plain Result. Its offsets
    // and one-byte tag were derived from this exact adapter signature.
    unsafe {
        let value = result_place.as_ptr();
        if *value.add(layout.result_tag as usize) != 0 {
            (*result).kind = 2;
            (*result).exit = *value.add(layout.result_error as usize);
        } else {
            let mut hold = [0; 24];
            for (word, offset) in hold.chunks_exact_mut(8).zip([
                layout.result_hi,
                layout.result_lo,
                layout.result_version,
            ]) {
                word.copy_from_slice(
                    &value
                        .add(offset as usize)
                        .cast::<u64>()
                        .read_unaligned()
                        .to_le_bytes(),
                );
            }
            invocation.hold = Some(hold);
        }
    }
    0
}

struct Heap {
    context: *mut Context,
    blocks: Vec<(NonNull<u8>, u64)>,
}

impl Heap {
    fn allocate(
        &mut self,
        size: u64,
        align: u64,
        charge: u64,
        kind: u8,
    ) -> Result<NonNull<u8>, ()> {
        self.blocks.try_reserve(1).map_err(|_| ())?;
        // SAFETY: the current root Context is live. The plan gives the physical
        // extent and kind, and the logical charge uses the sequence ABI.
        let pointer = unsafe {
            hirsel_core_alloc(
                self.context,
                ptr::null_mut(),
                size as usize,
                align as usize,
                charge,
                false,
                kind,
            )
        }
        .pointer;
        let pointer = NonNull::new(pointer).ok_or(())?;
        self.blocks.push((pointer, charge));
        // SAFETY: the fresh payload is uniquely owned through the heap.
        unsafe { pointer.as_ptr().write_bytes(0, size as usize) };
        Ok(pointer)
    }

    fn bytes(&mut self, bytes: &[u8]) -> Result<Buffer, ()> {
        let len = bytes.len();
        let data = if len == 0 {
            ptr::null_mut()
        } else {
            let pointer = self.allocate(
                len as u64,
                1,
                charge::seq(len as u64, 1).ok_or(())?,
                NATIVE_PLAIN,
            )?;
            // SAFETY: the new Bytes backing is disjoint and exactly len bytes.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.as_ptr(), len) };
            pointer.as_ptr()
        };
        Ok(Buffer {
            data,
            len,
            capacity: len,
        })
    }

    fn argument(
        &mut self,
        layout: &Layout,
        admitted: &AdmittedPublication,
    ) -> Result<NonNull<u8>, ()> {
        let argument = self.allocate(
            layout.argument_size,
            layout.argument_align,
            layout.argument_charge,
            NATIVE_PLAIN,
        )?;
        let len = admitted.len();
        let rows = self.allocate(
            layout.member_stride.checked_mul(len as u64).ok_or(())?,
            layout.member_align,
            charge::seq(len as u64, layout.member_logical).ok_or(())?,
            layout.member_native_kind as u8,
        )?;
        let root = admitted.root();
        let digest = self.bytes(&root.digest)?;
        // SAFETY: plan offsets describe the initialized argument's fields.
        unsafe {
            write_key(
                argument.as_ptr(),
                layout.root_kind,
                layout.root_digest,
                root,
                digest,
            );
            argument
                .as_ptr()
                .add(layout.members as usize)
                .cast::<Buffer>()
                .write(Buffer {
                    data: rows.as_ptr(),
                    len,
                    capacity: len,
                });
        }
        let mut index = 0;
        admitted.visit(|key, bytes| -> Result<(), ()> {
            let digest = self.bytes(&key.digest)?;
            let canonical = self.bytes(bytes)?;
            // SAFETY: the checked inventory has exactly len entries. Each
            // row fills one element of the allocated, aligned List backing.
            unsafe {
                let row = rows.as_ptr().add(index * layout.member_stride as usize);
                write_key(row, layout.member_kind, layout.member_digest, key, digest);
                row.add(layout.member_bytes as usize)
                    .cast::<Buffer>()
                    .write(canonical);
            }
            index += 1;
            Ok(())
        })?;
        Ok(argument)
    }
}

unsafe fn write_key(base: *mut u8, kind_at: u64, digest_at: u64, key: Key, digest: Buffer) {
    // SAFETY: caller owns the complete key place and derives offsets from its type.
    unsafe {
        base.add(kind_at as usize).write(key.kind);
        base.add(digest_at as usize).cast::<Buffer>().write(digest);
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        for (block, charge) in self.blocks.drain(..).rev() {
            // SAFETY: each allocation remains host-owned. No guest cleanup is
            // due for the loan. Free children before their containing storage.
            unsafe { hirsel_core_free(block, charge) };
        }
    }
}
