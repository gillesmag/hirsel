//! Single-executor launcher assembly with `STATE/objects/assemblies` cache lookup.
use super::*;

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
pub(super) fn assemble<'a>(
    ad: &'a Admission,
    admitted: AdmittedRelease<'_, RuntimeRelease>,
    recording: bool,
    hub: Option<open_publish::Hub<'_>>,
    deadline: Instant,
    recovery: Option<&super::super::recovery::Verified>,
    note: impl FnOnce(&AssemblyRecord, Option<open_publish::Image>) -> Result<Note, Failure>,
) -> Result<(Note, std::sync::MutexGuard<'a, ()>), Failure> {
    use super::super::objects::AssembledArtifact;
    use hirsel_core_driver::native::recipe_build::ServingExecutor;

    if let Some(proof) = recovery
        && let Release::Retained(record) = &proof.release
    {
        let guard = ad.publish.lock().unwrap();
        return Ok((note(record, None)?, guard));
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
    {
        let _publishing = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
        within_deadline()?;
        lease
            .publish(&ad.code, verified.recipe_bytes())
            .map_err(|e| unassembled(&e))?;
    }
    let launch_target = verified.recipe().launch.target.clone();
    let launch_backend = verified.recipe().launch.backend;
    let launch_allowance = verified.recipe().launch.n_place;
    let executable = hirsel_host_tools::compiler_executable().map_err(|e| unassembled(&e))?;
    crate::toolchain::native_target(&launch_target).map_err(Failure::Unassembled)?;
    let installed = crate::toolchain::require_installation(&executable, "launcher assembly", "")
        .map_err(|e| unassembled(&e))?;
    let flavour = hirsel_core_driver::installation::Flavour {
        record: recording,
        ..hirsel_core_driver::installation::Flavour::PLAIN
    };
    let runtime = crate::toolchain::installed_runtime(&installed, &launch_target, flavour)
        .map_err(|e| unassembled(&e))?;
    let link = crate::toolchain::installed_link(&installed, &launch_target)
        .map_err(|e| unassembled(&e))?;
    let staging = tempfile::tempdir_in(ad.state.join("assemble")).map_err(|e| unassembled(&e))?;
    let mut native = NativeOptions::development(
        ad.identity,
        launch_target.clone(),
        runtime,
        link,
        staging.path().join("image"),
        hirsel_store::collect::user().map_err(|e| unassembled(&e))?,
    );
    native.platform = installed
        .platform_pack(ad.identity, &launch_target)
        .map_err(|e| unassembled(&e))?;
    native.optimize = launch_backend == hirsel_core_ir::release_recipe::Backend::Llvm;
    native.recording = recording;

    // Decide ServingExecutor before codegen: a plain Place that needs no dedicated-only
    // capability or resolver builds ONLY a packed `hirsel_mod` (zero standalone ELF,
    // zero redundant `admit_local`). Any other release builds ONLY a dedicated executable.
    let (plan, executor) = verified
        .serving_plan(&native)
        .map_err(native_assembly_failure)?;
    let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
    let target_supports_module = hirsel_core_layout::Target::from_triple(&launch_target)
        .is_some_and(|target| {
            target
                .admits(hirsel_core_layout::OutputKind::Module)
                .is_ok()
        });
    let wants_packed = !recording
        && executor == ServingExecutor::Packed
        && !services.resolver.needed()
        && target_supports_module;
    if hub.is_some() && !wants_packed {
        return Err(Failure::Denied(
            "the release has no packed serving image".into(),
        ));
    }

    if wants_packed {
        let packed_toolchain = verified
            .packed_toolchain(&native)
            .map_err(native_assembly_failure)?;
        let describe_hub = |hub: &open_publish::Hub<'_>, module_path: &Path, decoded_bytes: u64| {
            let pack_host = installed.libexec("pack_host");
            let (image_bytes, describe) = hub.describe(
                &pack_host,
                &ad.state.join("code"),
                hirsel_core_ir::release_recipe::ObjectRef {
                    hash: root,
                    len: recipe_bytes,
                },
                decoded_bytes,
                module_path,
                staging.path(),
                launch_allowance,
                ad.diagnostics_bytes,
            )?;
            Ok::<_, Failure>((image_bytes, recipe_bytes, describe))
        };
        if let Some((record, guard)) = cached_assembly(&ad.publish, || {
            ad.records
                .find_cached(root, packed_toolchain, ContentHash::default(), false, true)
        })
        .map_err(|e| unassembled(&e))?
        {
            check(&record)?;
            let module_path = ad.records.module_path(record.identity);
            let hub_image = hub
                .as_ref()
                .map(|hub| describe_hub(hub, &module_path, record.decoded_bytes))
                .transpose()?;
            within_deadline()?;
            drop(lease);
            return Ok((note(&record, hub_image)?, guard));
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
                let hub_image = hub
                    .as_ref()
                    .map(|hub| describe_hub(hub, &product.executable, decoded_bytes))
                    .transpose()?;
                let guard = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
                within_deadline()?;
                ad.records
                    .put_assembly(&record, AssembledArtifact::Packed(&module_bytes))
                    .map_err(|e| unassembled(&e))?;
                within_deadline()?;
                drop(lease);
                return Ok((note(&record, hub_image)?, guard));
            }
            Err(NativeStop::Module(_)) if hub.is_some() => {
                return Err(Failure::Denied(
                    "the release has no packed serving image".into(),
                ));
            }
            // PACK-3 unsupported: fall through to a dedicated executable for non-Hub releases.
            Err(NativeStop::Module(_)) => {}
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
        return Ok((note(&record, None)?, guard));
    }
    let library = if native.optimize {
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
            Ok((note(&record, None)?, guard))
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
            let image = fs::read(product.executable).map_err(|e| unassembled(&e))?;
            let guard = ad.publish.lock().unwrap_or_else(|e| e.into_inner());
            within_deadline()?;
            ad.records
                .put_assembly(&record, AssembledArtifact::Executable(&image))
                .map_err(|e| unassembled(&e))?;
            within_deadline()?;
            drop(lease);
            Ok((note(&record, None)?, guard))
        }
    }
}
