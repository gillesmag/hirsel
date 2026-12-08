use super::*;
use crate::launcher::spawn::layout::{Destination, PackedPrepare};
use hirsel_core_ids::{hex, launch::Metadata};
use hirsel_rt_host::entry::{PrepareScope, take_inherited};
use hirsel_rt_host::runner_bindings::{ServingExecution, bind_prepare_fields};
use hirsel_rt_kernel::process::Entry;
use hirsel_rt_kernel::run_stop::{EndReason, Execution};
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::AsFd;
use std::path::Path;

#[doc(hidden)]
pub fn run_packed_prepare(compiler: hirsel_core_ids::CompilerIdentity, args: &[OsString]) -> i32 {
    match prepare(compiler, args) {
        Ok(status) => i32::from(status),
        Err(error) => {
            eprintln!("hirsel pack host Prepare: {error}");
            70
        }
    }
}

fn prepare(compiler: hirsel_core_ids::CompilerIdentity, args: &[OsString]) -> Result<u8, Error> {
    let [
        code,
        root,
        recipe_len,
        decoded_bytes,
        module,
        digest,
        allowance,
        export,
        attempt,
        places,
        entry_rights,
    ] = args
    else {
        return Err("invalid Prepare arguments".into());
    };
    let control = UnixStream::from(take_inherited(PackedPrepare::Control.number())?);
    let places = match places.to_str() {
        Some("0") => None,
        Some("1") => Some(UnixStream::from(take_inherited(
            PackedPrepare::Places.number(),
        )?)),
        _ => return Err("invalid Prepare places flag".into()),
    };
    let entries = match entry_rights.to_str() {
        Some("0") => EntryRights::default(),
        Some("1") => {
            EntryRights::receive(take_inherited(PackedPrepare::Entries.number())?, false)?.0
        }
        _ => return Err("invalid Prepare entry rights flag".into()),
    };
    let root = hirsel_core_driver::native::recipe_build::parse_root(
        root.to_str().ok_or("invalid Prepare recipe root")?,
    )
    .map_err(|_| "invalid Prepare recipe root")?;
    let root = ObjectRef {
        hash: root,
        len: recipe_len
            .to_str()
            .and_then(|text| text.parse::<u64>().ok())
            .ok_or("invalid Prepare recipe length")?,
    };
    let decoded_bytes = decoded_bytes
        .to_str()
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .ok_or("invalid Prepare decoded length")?;
    let digest = hex_field(digest, "invalid Prepare assembly digest")?;
    let attempt = hex_field(attempt, "invalid Prepare attempt")?;
    let allowance = allowance
        .to_str()
        .and_then(|text| text.parse::<u64>().ok())
        .ok_or("invalid Prepare allowance")?;
    let export = Path::new(export);
    let export_arg = export.to_str().ok_or("invalid Prepare export path")?;

    let (release, plan) = admit_packed(compiler, Path::new(code), root, decoded_bytes, None)?;
    let prepare_recipe = release.prepare_recipe()?.ok_or("the release is no Place")?;
    if allowance != release.recipe().launch.n_place {
        return Err("Prepare allowance differs from admitted recipe".into());
    }
    let bytes = std::fs::read(module)?;
    let installer = hirsel_pack::start_serving(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PROVIDER,
        BAND_BYTES,
        INSTALLED_BYTES,
        RETIRED_BYTES,
    ))
    .map_err(|refusal| format!("start_serving: {refusal:?}"))?;
    let prepared = installer
        .install_prepare(&prepare_recipe, &bytes, ContentHash(digest))
        .map_err(|refusal| format!("install Prepare: {refusal:?}"))?;
    drop((bytes, release));
    let pool = hirsel_pack::loader_handle(installer.loader()).ok_or("unregistered Prepare pool")?;
    let execution = Arc::new(Execution::in_pool(pool).ok_or("unregistered Prepare execution")?);

    let mut fates = Vec::new();
    let limit = super::super::session::MAX_FRAME;
    io::stdin()
        .lock()
        .take(limit as u64 + 1)
        .read_to_end(&mut fates)?;
    if fates.len() > limit {
        return Err("oversized Prepare fates".into());
    }
    let args = vec![
        b"--hirsel-prepare".to_vec(),
        export_arg.as_bytes().to_vec(),
        hex::encode(&attempt).into_bytes(),
        hex::encode(&digest).into_bytes(),
        hex::encode(&fates).into_bytes(),
    ];
    let launch = Metadata::embedded(Some(digest), &plan.target, allowance, false)
        .with_launch_identity(Some(prepare_recipe.factory.revision.0), true)
        .with_prepare(attempt, digest, fates);
    bind_prepare_fields(&execution, &launch)?;
    let grants = ExecutionGrants::open_prepare(
        &plan,
        PrepareScope {
            args,
            launch,
            stdout: io::stdout().as_fd().try_clone_to_owned()?,
            stderr: io::stderr().as_fd().try_clone_to_owned()?,
            control,
            places,
            export: export.to_path_buf(),
        },
        entries,
    )
    .map_err(|refusal| format!("Prepare grants: {refusal:?}"))?;
    execution.install_serving_startup(
        grants
            .serving_startup()
            .ok_or("Prepare has no lifecycle startup")?,
    )?;
    // SAFETY: admission checked the private wrapper ABI and the candidate's requirements.
    let entry = unsafe { std::mem::transmute::<usize, Entry>(prepared.prepare()) };
    HostPool::scope(1, POOL_BYTES, |pool| -> Result<u8, Error> {
        let (retired, wait) = std::sync::mpsc::sync_channel(1);
        // SAFETY: the retirement callback owns the admitted image and the
        // matching grants until the root and all its helper Units retire.
        unsafe {
            pool.admit_entry(execution, grants.config(), entry, move |_, status| {
                drop((grants, prepared));
                let _ = retired.send(status);
            })?;
        }
        match wait.recv()? {
            Ok(status) => Ok(status),
            Err(EndReason::RunStop(stop)) => {
                eprintln!("run stop: {}", stop.name());
                Ok(102)
            }
            Err(EndReason::HostStop) => Err("Prepare was stopped".into()),
        }
    })
    .map_err(io::Error::other)?
}

fn hex_field<const N: usize>(
    text: &std::ffi::OsStr,
    error: &'static str,
) -> Result<[u8; N], Error> {
    text.to_str()
        .and_then(hex::decode)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| error.into())
}
