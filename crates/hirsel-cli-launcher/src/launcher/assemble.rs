//! Single-executor launcher assembly with `STATE/objects/assemblies` cache lookup.
use super::*;
use hirsel_core_driver::native::recipe_build::ServingExecutor;

/// A recording always runs in its own process, so a shared class Room refuses it
/// before any verification.
pub(super) fn recording_room(approvals: &Approvals) -> Result<(), Failure> {
    use crate::operator::ClassRoom;
    match (&approvals.room, approvals.recording) {
        (Some(ClassRoom::Pool(_) | ClassRoom::ScopedPool(_)), true) => {
            Err(Failure::Denied("recording requires room: Process".into()))
        }
        _ => Ok(()),
    }
}

/// Intersect the verified launch plan with recording and the operator's class Room.
/// Explicit shared rooms do not fall back to separate processes.
pub(super) fn approved_executor(
    approvals: &Approvals,
    plan: ServingExecutor,
) -> Result<ServingExecutor, Failure> {
    use crate::operator::ClassRoom;
    let executor = if approvals.recording {
        ServingExecutor::Dedicated("recording")
    } else {
        plan
    };
    match (&approvals.room, executor) {
        (
            Some(ClassRoom::Pool(_) | ClassRoom::ScopedPool(_)),
            ServingExecutor::Dedicated(reason),
        ) => Err(Failure::Denied(format!("{reason} requires room: Process"))),
        (Some(ClassRoom::Process), ServingExecutor::Packed) => {
            Ok(ServingExecutor::Dedicated("approved Room"))
        }
        (_, allowed) => Ok(allowed),
    }
}

fn cached_assembly(
    publish: &Mutex<()>,
    lookup: impl FnOnce() -> io::Result<Option<AssemblyRecord>>,
) -> io::Result<Option<(AssemblyRecord, std::sync::MutexGuard<'_, ()>)>> {
    let guard = publish.lock().unwrap_or_else(|e| e.into_inner());
    let Some(record) = lookup()? else {
        return Ok(None);
    };
    Ok(Some((record, guard)))
}

#[cfg(test)]
#[path = "assembly_collection_law.rs"]
mod collection_law;

fn native_assembly_failure(error: NativeStop) -> Failure {
    match error {
        NativeStop::Pack7 { row, symbol, class } => Failure::Pack7 {
            row,
            symbol: symbol.to_owned(),
            class: class.to_owned(),
        },
        other => Failure::Unassembled(crate::toolchain::diagnostic(&other)),
    }
}

/// Publish the verified objects and recipe, assemble the single executor artifact
/// (packed `hirsel_mod` OR dedicated executable, hitting `STATE/objects/assemblies`
/// when a valid matching record already exists), and write the assembly record
/// ("Durable publication" steps 1-3). The publish lock protects the selected cache hit
/// or the newly written record until the worker sends the loop its reservation note.
#[expect(clippy::too_many_arguments, reason = "assembly authority and deadline")]
pub(super) fn assemble<'a>(
    ad: &'a Admission,
    admitted: AdmittedRelease<'_, RuntimeRelease>,
    recording: bool,
    executor: hirsel_core_driver::native::recipe_build::ServingExecutor,
    hub: Option<open_publish::Hub<'_>>,
    deadline: Instant,
    recovery: Option<&super::super::recovery::Verified>,
    describe: Option<&AtomicBool>,
    note: impl FnOnce(
        &AssemblyRecord,
        Option<open_publish::Image>,
        Option<Vec<u8>>,
    ) -> Result<Note, Failure>,
) -> Result<(Note, std::sync::MutexGuard<'a, ()>), Failure> {
    use super::super::objects::AssembledArtifact;
    use hirsel_core_driver::native::recipe_build::ServingExecutor;

    if let Some(proof) = recovery
        && let Release::Retained(record) = &proof.release
    {
        if record.packed != (executor == ServingExecutor::Packed) {
            return Err(Failure::Denied(
                "the retained artifact disagrees with its verified serving executor".into(),
            ));
        }
        let guard = ad.publish.lock().unwrap();
        return Ok((note(record, None, None)?, guard));
    }

    let within_deadline = || {
        if Instant::now() >= deadline {
            return Err(Failure::Invalid(
                "the admission deadline passed during assembly".into(),
            ));
        }
        Ok(())
    };
    within_deadline()?;
    let unassembled = |e: &dyn std::fmt::Display| Failure::Unassembled(e.to_string());
    let check = |record: &AssemblyRecord| {
        recovery
            .map(|proof| {
                proof
                    .check(record)
                    .map_err(|e| Failure::Denied(e.to_string()))
            })
            .transpose()
    };
    let (verified, lease) = admitted.into_parts();
    let root = verified.root();
    let recipe_bytes = verified.recipe_bytes().len() as u64;
    let launch_target = verified.recipe().launch.target.clone();
    let launch_backend = verified.recipe().launch.backend;
    let launch_allowance = verified.recipe().launch.n_place;
    let flavour = hirsel_core_driver::installation::Flavour {
        record: recording,
        ..hirsel_core_driver::installation::Flavour::PLAIN
    };
    let staging = tempfile::tempdir_in(ad.state.join("assemble")).map_err(|e| unassembled(&e))?;
    let (installed, native) = crate::toolchain::assembly_options(
        ad.identity,
        "launcher assembly",
        &launch_target,
        launch_backend,
        recording,
        staging.path().join("image"),
    )
    .map_err(Failure::Unassembled)?;

    let wants_packed = executor == ServingExecutor::Packed;
    // The recipe is published only for an installation whose runtime is the
    // registered one; the link holds the archive to the same digest again.
    installed
        .check_registered_runtime(&launch_target, flavour)
        .map_err(|e| unassembled(&e))?;
    {
        let _publishing = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
        within_deadline()?;
        lease
            .publish(&ad.code, verified.recipe_bytes())
            .map_err(|e| unassembled(&e))?;
    }
    let describe_template = |image: &File, record: &AssemblyRecord| {
        describe
            .map(|cancel| {
                describe_packed_template(
                    &verified,
                    &lease,
                    record,
                    image,
                    &installed.libexec("pack_host"),
                    staging.path(),
                    cancel,
                    deadline,
                    ad.diagnostics_bytes as usize,
                )
            })
            .transpose()
    };
    let describe_hub = |image: &Path, packed, digest, decoded_bytes| {
        hub.as_ref()
            .map(|hub| {
                let (image_bytes, describe) = hub.describe(
                    &installed.libexec("pack_host"),
                    &ad.state.join("code"),
                    hirsel_core_ir::release_recipe::ObjectRef {
                        hash: root,
                        len: recipe_bytes,
                    },
                    decoded_bytes,
                    image,
                    packed,
                    digest,
                    staging.path(),
                    launch_allowance,
                    ad.diagnostics_bytes,
                )?;
                Ok::<_, Failure>((image_bytes, recipe_bytes, describe))
            })
            .transpose()
    };

    if wants_packed {
        let packed_toolchain = verified
            .packed_toolchain(&native)
            .map_err(native_assembly_failure)?;
        if let Some((record, guard)) = cached_assembly(&ad.publish, || {
            ad.records
                .find_cached(root, packed_toolchain, ContentHash::default(), false, true)
        })
        .map_err(|e| unassembled(&e))?
        {
            check(&record)?;
            let module_path = ad.records.module_path(record.identity);
            let hub_image = describe_hub(&module_path, true, record.digest, record.decoded_bytes)?;
            let (description, guard) = if describe.is_some() {
                // The descriptor survives collection. Let the launcher's loop
                // collect or cancel while the inspector owns this file.
                let mut module = File::open(&module_path).map_err(|why| unassembled(&why))?;
                drop(guard);
                let description = describe_template(&module, &record)?;
                let guard = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
                within_deadline()?;
                match ad.records.assembly(record.identity) {
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        let mut bytes = Vec::new();
                        module
                            .read_to_end(&mut bytes)
                            .map_err(|why| unassembled(&why))?;
                        ad.records
                            .put_assembly(&record, AssembledArtifact::Packed(&bytes))
                            .map_err(|why| unassembled(&why))?;
                    }
                    Err(error) => return Err(unassembled(&error)),
                }
                (description, guard)
            } else {
                (None, guard)
            };
            within_deadline()?;
            drop(lease);
            return Ok((note(&record, hub_image, description)?, guard));
        }
        let mut module_native = native.clone();
        module_native.output = staging.path().join("module");
        within_deadline()?;
        let built = verified.assemble_place_module(&ad.code, &lease, &module_native);
        within_deadline()?;
        match built {
            Ok(product) => {
                let module_bytes = fs::read(&product.executable).map_err(|e| unassembled(&e))?;
                let decoded_bytes = ad.limits.decoded_bytes as u64;
                let record = AssemblyRecord::new_packed(
                    hirsel_core_ir::release_recipe::ObjectRef {
                        hash: root,
                        len: recipe_bytes,
                    },
                    packed_toolchain,
                    decoded_bytes,
                    &module_bytes,
                );
                check(&record)?;
                let hub_image =
                    describe_hub(&product.executable, true, record.digest, decoded_bytes)?;
                let description = if describe.is_some() {
                    let module =
                        File::open(&product.executable).map_err(|why| unassembled(&why))?;
                    describe_template(&module, &record)?
                } else {
                    None
                };
                let guard = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
                within_deadline()?;
                ad.records
                    .put_assembly(&record, AssembledArtifact::Packed(&module_bytes))
                    .map_err(|e| unassembled(&e))?;
                within_deadline()?;
                drop(lease);
                return Ok((note(&record, hub_image, description)?, guard));
            }
            Err(NativeStop::Module(_)) => {
                return Err(Failure::Denied(
                    "the release has no packed serving image".into(),
                ));
            }
            Err(stop) => return Err(native_assembly_failure(stop)),
        }
    }

    within_deadline()?;
    let audit = hirsel_core_driver::foreign_archive::late_load::selected(verified.recipe())
        .map_err(|e| unassembled(&e))?;
    if let Some((toolchain, link_closure)) = verified
        .dedicated_assembly_key(&native)
        .map_err(native_assembly_failure)?
        && let Some((record, guard)) = cached_assembly(&ad.publish, || {
            ad.records
                .find_cached(root, toolchain, link_closure, recording, false)
        })
        .map_err(|e| unassembled(&e))?
    {
        check(&record)?;
        if let Some(audit) = audit {
            audit
                .require_p3(ad.identity, record.link_closure)
                .map_err(|e| unassembled(&e))?;
        }
        within_deadline()?;
        drop(lease);
        let hub_image = describe_hub(
            &ad.records.image_path(record.digest),
            false,
            record.digest,
            record.decoded_bytes,
        )?;
        return Ok((note(&record, hub_image, None)?, guard));
    }
    let library = if native.codegen.optimized() {
        installed
            .product(ad.identity, "std")
            .map_err(|e| unassembled(&e))?
            .map(|image| image.store_root())
    } else {
        None
    };
    let publication = Publication::from_runtime(verified, &lease, ad.limits.decoded_bytes as u64)
        .map_err(|e| unassembled(&e))?;
    within_deadline()?;
    let outcome = publication.assemble_image_or_cached(
        &native,
        Default::default(),
        library.as_deref(),
        |toolchain, link_closure| {
            cached_assembly(&ad.publish, || {
                ad.records
                    .find_cached(root, toolchain, link_closure, recording, false)
            })
            .map_err(NativeStop::from)
        },
    );
    within_deadline()?;
    match outcome.map_err(native_assembly_failure)? {
        Ok((record, guard)) => {
            check(&record)?;
            if let Some(audit) = audit {
                audit
                    .require_p3(ad.identity, record.link_closure)
                    .map_err(|e| unassembled(&e))?;
            }
            within_deadline()?;
            drop(lease);
            let hub_image = describe_hub(
                &ad.records.image_path(record.digest),
                false,
                record.digest,
                record.decoded_bytes,
            )?;
            Ok((note(&record, hub_image, None)?, guard))
        }
        Err(product) => {
            let record = product
                .assembly
                .ok_or_else(|| Failure::Unassembled("assembly returned no record".into()))?;
            check(&record)?;
            if let Some(audit) = audit {
                audit
                    .require_p3(ad.identity, record.link_closure)
                    .map_err(|e| unassembled(&e))?;
            }
            let image = fs::read(&product.executable).map_err(|e| unassembled(&e))?;
            let hub_image = describe_hub(
                &product.executable,
                false,
                record.digest,
                record.decoded_bytes,
            )?;
            let guard = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
            within_deadline()?;
            ad.records
                .put_assembly(&record, AssembledArtifact::Executable(&image))
                .map_err(|e| unassembled(&e))?;
            within_deadline()?;
            drop(lease);
            Ok((note(&record, hub_image, None)?, guard))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "packed Describe inspection context"
)]
fn describe_packed_template(
    release: &RuntimeRelease,
    lease: &hirsel_core_driver::code_admission::ReleaseLease<'_>,
    record: &AssemblyRecord,
    module: &File,
    pack_host: &Path,
    scratch: &Path,
    cancel: &AtomicBool,
    deadline: Instant,
    diagnostics_bytes: usize,
) -> Result<Vec<u8>, Failure> {
    let _phase = hirsel_meter::trace::span("admitted packed Describe");
    let checkpoint = || {
        if cancel.load(Ordering::Relaxed) {
            Err(io::Error::other("describe was cancelled"))
        } else if Instant::now() >= deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the admission deadline passed during Describe",
            ))
        } else {
            Ok(())
        }
    };
    let failed = |e: &dyn std::fmt::Display| Failure::Invalid(format!("template describe: {e}"));
    let snapshot = tempfile::NamedTempFile::new_in(scratch).map_err(|why| failed(&why))?;
    release
        .write_packed_describe(
            lease,
            record,
            module,
            io::BufWriter::new(snapshot.as_file()),
            checkpoint,
        )
        .map_err(|why| failed(&why))?;
    let bytes = snapshot
        .as_file()
        .metadata()
        .map_err(|why| failed(&why))?
        .len();
    let mut command = crate::child_env::command(pack_host, crate::child_env::Kind::Inspection);
    command
        .current_dir(scratch)
        .arg("--describe-admitted")
        .arg(snapshot.path())
        .arg(record.recipe.to_string())
        .arg(record.digest.to_string())
        .arg(bytes.to_string());
    let left = deadline.saturating_duration_since(Instant::now());
    let limits = PublishLimits {
        cpu_seconds: left.as_secs().saturating_add(1),
        memory_bytes: hirsel_guard::DEFAULT_LIMIT,
        wall_ms: u64::try_from(left.as_millis())
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    };
    let n_place = release.recipe().launch.n_place;
    // Tag, attempt, two 32-byte names, two timings and the byte count.
    let answer_cap = n_place.min(super::super::session::MAX_FRAME as u64 - 112) as usize;
    let got = bounded::run(
        &mut command,
        PublishChild::Describe,
        limits,
        cancel,
        deadline,
        Some(answer_cap),
        diagnostics_bytes,
        "describe template",
    )
    .ok_or_else(|| Failure::Invalid("describe was cancelled".into()))??;
    if !got.status.success() || got.stdout.is_empty() {
        let why = String::from_utf8_lossy(&got.stderr);
        let mut detail = format!(
            "template describe ended with {}: {}",
            got.status,
            why.trim_end()
        );
        bounded::truncate_diagnostic(&mut detail, diagnostics_bytes);
        return Err(Failure::Invalid(detail));
    }
    let description = hirsel_sdk::Describe::read(&got.stdout).map_err(|why| failed(&why))?;
    if description.digest != record.digest.0 || description.n_place != n_place {
        return Err(Failure::Invalid(
            "Describe names a different packed assembly or allowance".into(),
        ));
    }
    Ok(got.stdout)
}
