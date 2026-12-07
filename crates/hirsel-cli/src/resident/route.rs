//! Resident routing, opt-out switch (`HIRSEL_NO_RESIDENT`), and Buck2/CI/sandbox
//! auto-start suppression.
use super::memo;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// The single opt-out/override environment variable for resident routing.
pub(crate) const NO_RESIDENT_VARIABLE: &str = "HIRSEL_NO_RESIDENT";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    /// `HIRSEL_NO_RESIDENT=1`: never connect to or start a daemon.
    Disabled,
    /// Detected Buck2/CI/ephemeral sandbox with `HIRSEL_NO_RESIDENT` unset:
    /// never auto-start a daemon; connect only if one already listens.
    AutoConnectOnly,
    /// Default interactive mode or `HIRSEL_NO_RESIDENT=0`: connect and
    /// auto-start a resident daemon when none runs.
    AutoStart,
}

pub(super) fn parse_mode(
    no_resident: Option<&[u8]>,
    buck_scratch: Option<&[u8]>,
    test_cwd: Option<&[u8]>,
    ci: Option<&[u8]>,
    private_runtime: bool,
) -> Result<Mode, String> {
    if let Some(value) = no_resident {
        return match value {
            b"1" => Ok(Mode::Disabled),
            b"0" => Ok(Mode::AutoStart),
            _ => Err(format!("{NO_RESIDENT_VARIABLE} expects 0 or 1")),
        };
    }
    let in_buck2 =
        buck_scratch.is_some_and(|v| !v.is_empty()) || test_cwd.is_some_and(|v| !v.is_empty());
    let in_ci = ci.is_some_and(|v| !v.is_empty() && v != b"0" && !v.eq_ignore_ascii_case(b"false"));
    if in_buck2 || in_ci || !private_runtime {
        Ok(Mode::AutoConnectOnly)
    } else {
        Ok(Mode::AutoStart)
    }
}

pub(super) fn mode() -> Result<Mode, String> {
    let no_resident = std::env::var_os(NO_RESIDENT_VARIABLE);
    let buck_scratch = std::env::var_os("BUCK_SCRATCH_PATH");
    let test_cwd = std::env::var_os("HIRSEL_TEST_CWD");
    let ci = std::env::var_os("CI");
    parse_mode(
        no_resident.as_ref().map(|v| v.as_bytes()),
        buck_scratch.as_ref().map(|v| v.as_bytes()),
        test_cwd.as_ref().map(|v| v.as_bytes()),
        ci.as_ref().map(|v| v.as_bytes()),
        hirsel_host_tools::has_private_runtime_directory(),
    )
}

pub(super) struct Route {
    pub(super) retryable: bool,
    pub(super) is_test: bool,
    pub(super) input: memo::Input,
}

/// Route a `check`, `build`, `run`, `test` or standalone `eval` request to the
/// resident compiler of its toolchain.
pub(super) fn route(args: &[String]) -> Option<Route> {
    use hirsel_cli_args::CompilerOption as Opt;
    use hirsel_cli_args::EvalOption as EOpt;
    let parsed = hirsel_cli_args::parse(args.iter().cloned()).ok()?;
    if let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Eval(invocation)) = parsed {
        // Live `--dev`, `--store dev...`, and stdin (`-`) run in the caller or dev worker.
        if invocation.positional.as_deref() == Some("-") {
            return None;
        }
        let mut package = PathBuf::from(".");
        for option in &invocation.options {
            match option {
                EOpt::EvalDev | EOpt::EvalStore(_) => return None,
                EOpt::InPackage(dir) => package = PathBuf::from(dir),
                _ => {}
            }
        }
        return Some(Route {
            retryable: true,
            is_test: false,
            input: memo::Input::Package(package, None),
        });
    }
    let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Compiler(invocation)) = parsed
    else {
        return None;
    };
    if !matches!(invocation.command.name, "check" | "build" | "run" | "test") {
        return None;
    }
    let is_test = invocation.command.name == "test";
    // A test session's launches may already have had effects.
    let mut retryable = !is_test;
    let mut manifest = None;
    let mut recipe = None;
    let mut entry = None;
    for option in &invocation.options {
        match option {
            // A workspace session runs its members in its own process.
            Opt::Workspace => return None,
            // Remote test runs dispatch over HTTPS with zero local compilation.
            Opt::TestRemote(_) => return None,
            Opt::Inputs(value) => manifest = Some(PathBuf::from(value)),
            Opt::Recipe(value) => recipe = Some(value.clone()),
            Opt::Entry(value) => entry = Some(value.clone()),
            // Ordinary compiler stores publish by content. A durable code
            // store also refreshes publication times. A custom linker can
            // have its own effects. Never repeat either after a lost reply.
            Opt::CodeStore(_) | Opt::Cc(_) => retryable = false,
            Opt::Grant(value)
                if invocation.command.name == "run" && value.starts_with("Foreign=") =>
            {
                retryable = false;
            }
            _ => {}
        }
    }
    let input = if let Some(recipe) = recipe {
        memo::Input::Recipe(recipe)
    } else if let Some(manifest) = manifest {
        memo::Input::Manifest(manifest, entry)
    } else {
        let package = PathBuf::from(invocation.positional.as_deref().unwrap_or("."));
        memo::Input::Package(package, entry)
    };
    Some(Route {
        retryable,
        is_test,
        input,
    })
}
