use super::layout::PackedPrepare;
use super::*;
use crate::launcher::supervision::PlacesStream;

#[expect(clippy::too_many_arguments, reason = "resources for a launcher child")]
pub(super) fn spawn(
    protected: &hirsel_rt_host::os::launcher_paths::LauncherPaths,
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    workdir: BorrowedFd<'_>,
    shown: &Path,
    scratch: &Path,
    launch: &Launch,
    image: &Image,
    packed: &super::super::PackedRelease,
    pack_host: Option<&Path>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let Mode::Prepare(attempt, export, fates) = &launch.mode else {
        unreachable!("Packed Prepare is a Prepare launch");
    };
    let path = prepare_export(scratch, export)?;
    let program = match pack_host {
        Some(path) => path.to_path_buf(),
        None => crate::operator_cli::installed("pack_host")
            .map_err(|why| io::Error::other(format!("pack host helper: {why}")))?,
    };
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    protected.designate(&mut command);
    command
        .arg("--prepare")
        .arg(&packed.code)
        .arg(packed.root.hash.to_string())
        .arg(packed.root.len.to_string())
        .arg(packed.decoded_bytes.to_string())
        .arg(&packed.module)
        .arg(hex::encode(&image.digest))
        .arg(image.n_place.to_string())
        .arg(&path)
        .arg(hex::encode(&attempt.bytes()))
        .arg(if image.services.places.is_some() {
            "1"
        } else {
            "0"
        });

    let (ours, theirs) = UnixStream::pair()?;
    let control = Conn::new(poll, ours)?;
    let mut input = tempfile::tempfile()?;
    input.write_all(fates)?;
    input.rewind()?;
    let null = File::options().write(true).open("/dev/null")?;
    #[cfg(test)]
    let stderr_override = stderr;
    #[cfg(not(test))]
    let stderr_override: Option<&File> = None;
    let (stderr_tail, stderr_write) = if stderr_override.is_some() {
        (None, None)
    } else {
        let (tail, write) = super::super::stderr_tail::StderrTail::pipe(poll)?;
        (Some(tail), Some(write))
    };
    let stderr_fd = match &stderr_write {
        Some(write) => write.as_raw_fd(),
        None => stderr_override.unwrap_or(&null).as_raw_fd(),
    };
    let mut slots = vec![
        (above_launch_slots(input.as_raw_fd())?, PackedPrepare::Stdin),
        (above_launch_slots(null.as_raw_fd())?, PackedPrepare::Stdout),
        (above_launch_slots(stderr_fd)?, PackedPrepare::Stderr),
        (
            above_launch_slots(theirs.as_raw_fd())?,
            PackedPrepare::Control,
        ),
    ];
    let places = if let Some(params) = &image.services.places {
        let (ours, theirs) = UnixStream::pair()?;
        slots.push((
            above_launch_slots(theirs.as_raw_fd())?,
            PackedPrepare::Places,
        ));
        Some(PlacesStream::new(Conn::new(poll, ours)?, params.clone()))
    } else {
        None
    };
    let secret_delivery = if image.sealed.is_empty() {
        command.arg("0");
        None
    } else {
        command.arg("1");
        let (read, delivery) = SecretDelivery::channel(
            poll,
            &super::super::sealed::packed_rights(
                &image.sealed,
                &protected.state,
                &std::path::absolute(shown)?,
                false,
            )?,
        )?;
        slots.push((
            above_launch_slots(read.as_raw_fd())?,
            PackedPrepare::Entries,
        ));
        Some(delivery)
    };
    let prepared = prepare(&command, FdTable::program(slots)?)?;
    drop(stderr_write);
    let group = cgroup_root
        .map(|root| cgroup::Group::create(root, &launch.child()))
        .transpose()?;
    let outcome = (|| {
        let directory = group.as_ref().map(cgroup::Group::directory).transpose()?;
        platform::begin(&prepared, workdir, directory.as_ref(), false)
    })();
    match outcome {
        Ok(outcome) => Ok((
            outcome,
            PreparedChild {
                opener: None,
                secret_delivery,
                reattach_front: false,
                opening: None,
                endpoint: Some(control),
                front: None,
                answer: None,
                install_target: None,
                triggers: Some((path.join("TRIGGERS"), image.n_place)),
                cgroup: group,
                places,
                telemetry: None,
                stderr: stderr_tail,
            },
        )),
        Err(error) => {
            if let Some(group) = group {
                cleanup_cgroup(group)?;
            }
            Err(error)
        }
    }
}

pub(super) fn prepare_export(scratch: &Path, export: &str) -> io::Result<PathBuf> {
    if export.is_empty()
        || !export
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "export name"));
    }
    Ok(scratch.join(export))
}
