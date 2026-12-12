use super::*;

/// Run a Packed Place's grant-free Describe or Preview in a one-shot helper.
#[cfg_attr(
    test,
    expect(
        clippy::too_many_arguments,
        reason = "packed inspection launch context"
    )
)]
pub(super) fn spawn_packed_inspection(
    poll: &Readiness,
    cgroup_root: Option<&Path>,
    workdir: BorrowedFd<'_>,
    launch: &Launch,
    n_place: u64,
    packed: &super::super::PackedRelease,
    pack_host: Option<&Path>,
    #[cfg(test)] stderr: Option<&File>,
) -> io::Result<(StartOutcome, PreparedChild)> {
    let program = match pack_host {
        Some(path) => path.to_path_buf(),
        None => crate::operator_cli::installed("pack_host")
            .map_err(|why| io::Error::other(format!("pack host helper: {why}")))?,
    };
    let mut command = crate::child_env::command(&program, crate::child_env::Kind::Helper);
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let (flag, input) = if let Mode::Preview(_, old) = &launch.mode {
        let mut input = tempfile::tempfile()?;
        input.write_all(old)?;
        input.rewind()?;
        ("--preview", Some(input))
    } else {
        ("--describe", None)
    };
    command
        .arg(flag)
        .arg(&packed.code)
        .arg(packed.root.hash.to_string())
        .arg(packed.root.len.to_string())
        .arg(packed.decoded_bytes.to_string())
        .arg(&packed.module)
        .arg(n_place.to_string());
    let out = tempfile::tempfile()?;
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
    let slots = vec![
        (
            above_launch_slots(input.as_ref().unwrap_or(&null).as_raw_fd())?,
            Stdio::Stdin,
        ),
        (above_launch_slots(out.as_raw_fd())?, Stdio::Stdout),
        (above_launch_slots(stderr_fd)?, Stdio::Stderr),
    ];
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
                handover: None,
                opener: None,
                secret_delivery: None,
                reattach_front: false,
                opening: None,
                endpoint: None,
                front: None,
                answer: Some((out, n_place)),
                install_target: None,
                triggers: None,
                cgroup: group,
                places: None,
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
