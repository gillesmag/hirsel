use super::NativeStop;
use std::process::Command;

pub fn command(command: &mut Command) -> Result<Vec<u8>, NativeStop> {
    command_stdout(command, Command::output)
}

fn command_stdout(
    command: &mut Command,
    output: impl FnOnce(&mut Command) -> std::io::Result<std::process::Output>,
) -> Result<Vec<u8>, NativeStop> {
    let result = output(command).map_err(|e| NativeStop::Link(format!("run {command:?}: {e}")))?;
    if !result.status.success() {
        return Err(NativeStop::Link(crate::tool_inputs::tool_failure(
            format_args!("{command:?}"),
            command.get_program(),
            &result,
        )));
    }
    Ok(result.stdout)
}

pub(super) fn linker_command(command: &mut Command) -> Result<Vec<u8>, NativeStop> {
    match crate::host::linker_rusage::canary_log() {
        Some(log) => command_stdout(command, |command| {
            crate::host::linker_rusage::output_with_rusage(command, &log)
        }),
        None => self::command(command),
    }
}
