//! One-shot `pack_host --describe` mode: open a packed Place module on an ephemeral
//! Store and emit its canonical `Describe` bytes on stdout without a standalone ELF.
use super::*;

#[doc(hidden)]
pub fn describe_packed_place(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[std::ffi::OsString],
) -> i32 {
    let [code, root, module, n_place] = args else {
        eprintln!("hirsel pack host --describe requires <code> <root> <module> <n_place>");
        return 2;
    };
    let code = PathBuf::from(code);
    let Some(root_str) = root.to_str() else {
        eprintln!("hirsel pack host --describe: invalid root");
        return 2;
    };
    let Ok(root) = hirsel_core_driver::native::recipe_build::parse_root(root_str) else {
        eprintln!("hirsel pack host --describe: invalid root hash");
        return 2;
    };
    let module = PathBuf::from(module);
    let Ok(n_place) = n_place.to_str().unwrap_or("").parse::<u64>() else {
        eprintln!("hirsel pack host --describe: invalid n_place");
        return 2;
    };
    match describe_packed_inner(compiler, &code, root, &module, n_place) {
        Ok(bytes) => {
            use std::io::Write as _;
            if let Err(error) = std::io::stdout()
                .write_all(&bytes)
                .and_then(|()| std::io::stdout().flush())
            {
                eprintln!("hirsel pack host --describe: {error}");
                return 70;
            }
            0
        }
        Err(error) => {
            eprintln!("hirsel pack host --describe: {error}");
            70
        }
    }
}

fn describe_packed_inner(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ContentHash,
    module: &std::path::Path,
    n_place: u64,
) -> Result<Vec<u8>, Error> {
    let (release, plan) = admit_packed(compiler, code, root)?;
    let recipe = release.serving_recipe()?.ok_or("the release is no Place")?;
    drop(release);
    let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
    let bytes = std::fs::read(module)?;
    let digest = hirsel_mod::digest(&bytes);
    let temp = tempfile::tempdir()?;
    let workdir = temp.path().join("store");
    let scratch = temp.path().join("scratch");
    std::fs::create_dir_all(&workdir)?;
    std::fs::create_dir_all(&scratch)?;
    for dir in &plan.directories {
        let stripped = dir
            .strip_prefix(hirsel_core_ids::launch::READ_ONLY_DIR_PREFIX)
            .unwrap_or(dir);
        if stripped.is_empty() || stripped == "." || stripped.starts_with('\0') {
            continue;
        }
        let rel = std::path::Path::new(stripped);
        if !rel.is_absolute() {
            std::fs::create_dir_all(workdir.join(rel))?;
        }
    }
    let (control, mut life) = UnixStream::pair()?;
    let (front, _ingress) = UnixStream::pair()?;
    let (places_child, places_thread) = if services.needs_places() {
        let (child, mut host) = UnixStream::pair()?;
        let thread = std::thread::spawn(move || {
            use std::io::{Read as _, Write as _};
            let mut len_buf = [0u8; 8];
            while host.read_exact(&mut len_buf).is_ok() {
                let len = u64::from_le_bytes(len_buf) as usize;
                if len == 0 || len > (1 << 20) {
                    break;
                }
                let mut frame = vec![0u8; len];
                if host.read_exact(&mut frame).is_err() {
                    break;
                }
                let reply: &[u8] = if frame[0] == 4 {
                    // SEED: OK(0) + 3 empty u64-length-prefixed slices (25 bytes total).
                    &[0u8; 25]
                } else {
                    // UNAVAILABLE(5)
                    &[5u8]
                };
                if host
                    .write_all(&(reply.len() as u64).to_le_bytes())
                    .and_then(|()| host.write_all(reply))
                    .is_err()
                {
                    break;
                }
            }
        });
        (Some(child), Some(thread))
    } else {
        (None, None)
    };
    let described = HostPool::scope(2, POOL_BYTES, |pool| {
        let installer = hirsel_pack::start_serving(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PROVIDER,
            BAND_BYTES,
            INSTALLED_BYTES,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        ))
        .map_err(|refused| format!("start_serving: {refused:?}"))?;
        let image = PackedImage::open(installer, &recipe, &bytes, digest)
            .map_err(|refusal| format!("install: {refusal:?}"))?;
        let loader = installer.loader();
        ContainedWorker::scope(|runtime| -> Result<Vec<u8>, String> {
            let slot = PackedSlot::new(loader);
            let place = slot
                .stage(runtime, 0, &image, plan.root_limit, n_place)
                .and_then(|staged| staged.publish(runtime))
                .map_err(|error| format!("publish: {error:?}"))?;
            let launch = serving_launch(&recipe, digest.0, &plan.target, n_place)
                .with_wake(60_000)
                .with_serving_generation(1);
            let grants = ExecutionGrants::open_serving(
                &plan,
                ExecutionScope {
                    workdir: File::open(&workdir).map_err(|e| e.to_string())?.into(),
                    args: vec![b"--hirsel-activation=0".to_vec()],
                    launch,
                    stdout: Some(null().map_err(|e| e.to_string())?),
                    stderr: Some(null().map_err(|e| e.to_string())?),
                    serving: Some(ServingScope {
                        front,
                        control,
                        places: places_child,
                        scratch,
                    }),
                },
                None,
                Resolver::default(),
            )
            .map_err(|refusal| format!("grants: {refusal:?}"))?;
            let stop = place.stop_handle();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            // SAFETY: grants come from the admitted launch plan; this thread owns the
            // execution's stop and drain until completion.
            let served = unsafe {
                place.serve(runtime, &mut loader.worker(), pool, grants, move |result| {
                    let _ = done_tx.send(result);
                })
            }
            .map_err(|error| format!("serve: {error:?}"))?;
            let result = match read_message(&mut life) {
                Ok((payload, _)) => match super::super::session::HostReply::decode(&payload) {
                    Ok(super::super::session::HostReply::Opened(ready)) => Ok(ready.describe),
                    Ok(super::super::session::HostReply::Refused(why)) => Err(why),
                    Ok(_) => Err("unexpected lifecycle reply during describe".into()),
                    Err(error) => Err(format!("malformed lifecycle reply: {error}")),
                },
                Err(error) => Err(format!("lifecycle stream ended before Opened: {error}")),
            };
            let _ = write_message(
                &mut life,
                &super::super::session::HostCommand::Drain.encode(),
                &[],
            );
            stop.request_host_stop();
            drop((life, _ingress));
            let _ = done_rx.recv();
            let _ = served.reap(runtime);
            result
        })
        .map_err(|stop| format!("{stop:?}"))?
    })
    .map_err(|error| -> Error { error.into() })?;
    if let Some(thread) = places_thread {
        let _ = thread.join();
    }
    described.map_err(|error| -> Error { error.into() })
}
