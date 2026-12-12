//! Native Compiler queue and socket custody at the two host ABI entry points.
#![cfg(target_os = "linux")]
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::Joined;
hirsel_guard::install!();
use hirsel_core_rt as _;
use hirsel_rt_host::{
    host::compiler::{Call, hirsel_core_os_compiler_ops, queue_usage},
    host_file::Files,
    host_ops::{
        hirsel_core_check_library, hirsel_core_compiler_check_library_input,
        hirsel_core_compiler_library_pipe,
    },
    net::empty_buffer,
    os::OsProvider,
    provider::COMPILER_CHECK_LIBRARY_INPUT,
};
use hirsel_rt_kernel::{
    Context,
    entry::Grant,
    process::{Config, View},
    provider::*,
};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    ptr,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

// Registry 4406's FIRST_C package `acme.dev/leaf` 1.0.0, re-encoded as content v7 (minimum
// 0.6.0, default comptime allowances); ROOT is its `hirsel.library-root.v1` digest.
const ROOT: &[u8] = b"57c38ea96024c844cbfdffc2f8a7378460fa7dd65b3d3c83dfc0116a2ee508ab";
const CONTENT: &str = "070006000d61636d652e6465762f6c65616601000000096368617267652d7631808080088080802080208080801000010b6c6561662e68697273656c01046c6561661a70756220666e206f6e652829202d3e20753634207b2031207d0a0000";

fn pair(ctx: &mut Context, files: &mut Files) -> (UnixStream, u64) {
    let pair = unsafe { hirsel_core_compiler_library_pipe(ctx, 1, 0) };
    assert_eq!((pair.status, pair.error), (0, IoError::OK));
    assert_ne!(pair.value, pair.written);
    let fd = unsafe { BorrowedFd::borrow_raw(files.sockets.fd(pair.value)) };
    let stream = UnixStream::from(fd.as_fd().try_clone_to_owned().unwrap());
    assert!(files.sockets.release(pair.value));
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    (stream, pair.written)
}

fn check(ctx: &mut Context, receiver: Option<u64>, input: &[u8]) -> (Outcome, Vec<u8>) {
    let view = View {
        data: input.as_ptr(),
        len: input.len(),
    };
    let mut buffer = empty_buffer();
    let result = unsafe {
        match receiver {
            Some(key) => {
                hirsel_core_compiler_check_library_input(ctx, 1, key, &view, &mut buffer, 0)
            }
            None => hirsel_core_check_library(ctx, 1, &view, &mut buffer, 0),
        }
    };
    let mut reply = Vec::new();
    if let Some(data) = ptr::NonNull::new(buffer.data) {
        unsafe {
            reply.extend_from_slice(std::slice::from_raw_parts(data.as_ptr(), buffer.len));
            hirsel_rt_kernel::block::free_in(
                ctx,
                data,
                hirsel_core_layout::charge::seq(buffer.capacity as u64, 1).unwrap(),
            );
        }
    }
    (result, reply)
}

fn request(call: &mut Call, binding: u64, manifest: &[u8]) -> Request {
    Request {
        operation: COMPILER_CHECK_LIBRARY_INPUT,
        mode: 0,
        handle: binding,
        site: 0,
        path: ptr::from_mut(call).cast(),
        path_len: 0,
        buffer: Buffer {
            data: manifest.as_ptr().cast_mut(),
            len: manifest.len(),
            capacity: 0,
        },
    }
}

fn credit(peer: &mut UnixStream) {
    let mut byte = [0];
    peer.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [1]);
}

fn await_retirement(binding: u64) {
    let until = Instant::now() + Duration::from_secs(5);
    while unsafe { queue_usage(binding) } != (0, 0) {
        assert!(Instant::now() < until, "helper retained its reservation");
        std::thread::yield_now();
    }
}

unsafe extern "C" fn diagnostic(_: *mut u8, _: *const u8, _: usize) {}

#[test]
fn library_input_queue_custody_and_hcl2() {
    let worker = std::path::PathBuf::from(std::env::var_os("HIRSEL_COMPILER_WORKER").unwrap());
    let worker = if worker.is_absolute() {
        worker
    } else {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(worker)
            .canonicalize()
            .unwrap()
    };
    let operations = &hirsel_core_os_compiler_ops;
    let binding = (operations.bind)(
        worker,
        None,
        &[
            "host.compiler.workers=1",
            "host.compiler.queue=1",
            "host.registry.check.output_bytes=65536",
            "host.registry.check.diagnostics_bytes=65536",
            "host.compiler.evaluate_bytes=1024",
        ],
    )
    .unwrap();
    let mut os = OsProvider::from_streams(None, None);
    let provider = os.provider_with(None, Some(operations), None);
    let grant = Grant {
        kind: GrantKind::Compiler as u8,
        provider: &provider,
        handle: binding.handle,
        terminal: false,
    };
    let config = Config {
        root_limit: 1 << 20,
        args: ptr::null(),
        args_len: 0,
        grants: ptr::null(),
        grants_len: 0,
        provider: &provider,
        state: ptr::null_mut(),
        diagnostic,
        describe: None,
        scheduler: Default::default(),
        stop_fd: 2,
        capabilities: &grant,
        capabilities_len: 1,
        close_grants: None,
        launch: ptr::null(),
        describe_output: None,
    };
    let mut files = Files::default();
    let mut ctx = hirsel_rt_kernel::context::new(config.root_limit);
    ctx.host_files = files.handle().into();
    ctx.run = &config;
    hirsel_rt_kernel::causes::task_start(&mut ctx).unwrap();
    let content = hirsel_core_ids::hex::decode(CONTENT).unwrap();
    let mut manifest = 64u64.to_le_bytes().to_vec();
    manifest.extend(ROOT);
    manifest.extend((content.len() as u64).to_le_bytes());
    let mut ordinary = manifest.clone();
    ordinary.extend(&content);
    ordinary.extend([0; 16]);
    manifest.extend([0; 16]);
    let charged = manifest.len() as u64 + 65536 + 65536;
    let usage = || unsafe { queue_usage(binding.handle) };

    let (mut rejected, key) = pair(&mut ctx, &mut files);
    assert_eq!(check(&mut ctx, Some(key), &[]).0.value, 1);
    assert_eq!(rejected.read(&mut [0]).unwrap(), 0);
    assert_eq!(usage(), (0, 0));

    let (mut active, key) = pair(&mut ctx, &mut files);
    let mut running = unsafe { Call::library_input(files.handle(), key) };
    let mut first = request(&mut running, binding.handle, &manifest);
    let issue = |row: &mut Request, token| unsafe { (provider.issue)(provider.state, row, token) };
    let abort = |row: &mut Request, token| unsafe {
        (provider.abort)(provider.state, row, token, ABORT_CANCEL)
    };
    assert_eq!(issue(&mut first, 101).kind, STEP_PENDING);
    credit(&mut active);
    assert_eq!(usage(), (1, charged));
    assert!(files.sockets.is_empty());

    let (mut waiting, key) = pair(&mut ctx, &mut files);
    let mut queued = unsafe { Call::library_input(files.handle(), key) };
    let mut second = request(&mut queued, binding.handle, &manifest);
    assert_eq!(issue(&mut second, 102).kind, STEP_PENDING);
    assert_eq!(usage(), (2, 2 * charged));
    let (mut busy, key) = pair(&mut ctx, &mut files);
    assert_eq!(check(&mut ctx, Some(key), &manifest).0.value, 8);
    assert_eq!(busy.read(&mut [0]).unwrap(), 0);
    assert_eq!(usage(), (2, 2 * charged));
    abort(&mut second, 102);
    assert_eq!(waiting.read(&mut [0]).unwrap(), 0);
    assert_eq!(usage(), (1, charged));
    abort(&mut first, 101);
    assert_eq!(active.read(&mut [0]).unwrap(), 0);
    await_retirement(binding.handle);

    stopped_generation_retires_input(&config, &manifest, binding.handle, charged);

    let (expected, facts) = check(&mut ctx, None, &ordinary);
    assert_eq!(expected.value, 0, "{}", String::from_utf8_lossy(&facts));
    assert!(
        facts
            .windows(b"acme.dev/leaf".len())
            .any(|name| name == b"acme.dev/leaf")
    );
    let (mut peer, key) = pair(&mut ctx, &mut files);
    let producer = std::thread::spawn(move || {
        credit(&mut peer);
        peer.write_all(&(content.len() as u32).to_le_bytes())
            .unwrap();
        peer.write_all(&content).unwrap();
        credit(&mut peer);
        peer.write_all(&0u32.to_le_bytes()).unwrap();
        credit(&mut peer);
        peer.write_all(&u32::MAX.to_le_bytes()).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    });
    let (outcome, reply) = check(&mut ctx, Some(key), &manifest);
    producer.joined();
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    assert_eq!(reply, facts);
    assert!(files.sockets.is_empty());
    await_retirement(binding.handle);

    let (mut cancelled, key) = pair(&mut ctx, &mut files);
    ctx.cancel_requested.store(true, Ordering::Release);
    assert_eq!(
        check(&mut ctx, Some(key), &manifest).0.status,
        Outcome::CANCELLED.status
    );
    assert_eq!(cancelled.read(&mut [0]).unwrap(), 0);
    assert!(files.sockets.is_empty());
    assert_eq!(usage(), (0, 0));
    ctx.release();
}

fn stopped_generation_retires_input(config: &Config, manifest: &[u8], binding: u64, charged: u64) {
    use hirsel_rt_kernel::{
        process::MainResult,
        run_stop::{EndReason, Execution, run_contained_worker},
    };
    use std::sync::mpsc::{SyncSender, sync_channel};
    struct Arguments<'a> {
        peer: SyncSender<UnixStream>,
        manifest: &'a [u8],
    }
    unsafe extern "C" fn entry(ctx: *mut Context, cfg: *const Config, _: *mut MainResult) -> u8 {
        unsafe {
            let args = &*(*cfg).state.cast::<Arguments>();
            let files = hirsel_rt_host::host_file::files(ctx);
            let (peer, key) = pair(&mut *ctx, &mut *files);
            args.peer.send(peer).unwrap();
            check(&mut *ctx, Some(key), args.manifest);
        }
        1
    }
    let generation = Execution::contained();
    let (send, receive) = sync_channel(1);
    let mut args = Arguments {
        peer: send,
        manifest,
    };
    let config = Config {
        state: ptr::from_mut(&mut args).cast(),
        ..*config
    };
    std::thread::scope(|scope| {
        let generation = &generation;
        let stop = scope.spawn(move || {
            let mut peer = receive.recv_timeout(Duration::from_secs(8)).unwrap();
            credit(&mut peer);
            assert_eq!(unsafe { queue_usage(binding) }, (1, charged));
            assert!(generation.request_host_stop());
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        });
        let result = unsafe { run_contained_worker(generation, &config, entry) };
        assert_eq!(result, Err(EndReason::HostStop));
        stop.join().unwrap();
    });
    await_retirement(binding);
}
