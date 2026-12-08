use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

use crate::tape_cli::outputs::Mode;

type Error = Box<dyn std::error::Error>;

/// A built program's arguments, launch environment, and the scratch that keeps it alive.
pub struct Launch {
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub(crate) image: PathBuf,
    pub(crate) mode: Mode,
    pub(crate) keep: Option<hirsel_store::Scratch>,
    pub(crate) json_helper: Option<(&'static str, hirsel_envelope::ContractMode)>,
}

impl Launch {
    fn command(argv: &[OsString], env: &[(OsString, OsString)]) -> Command {
        #[expect(
            clippy::disallowed_methods,
            reason = "the request carries the run's whole environment, which envs sets"
        )]
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .envs(env.iter().map(|(name, value)| (name, value)));
        command
    }

    pub(super) fn run(&self) -> Result<i32, Error> {
        if let Some((name, contract)) = self.json_helper {
            hirsel_cli_launcher::operator_cli::helper_output::capture(
                name,
                contract,
                Self::command(&self.argv, &self.env),
                &self.image,
            )
        } else {
            Self::execute_mode(&self.argv, &self.env, &self.mode, &self.image)
        }
    }

    /// Run the program and return its exit status, or 128 plus the signal number.
    pub fn execute(argv: &[OsString], env: &[(OsString, OsString)]) -> Result<i32, Error> {
        Self::execute_mode(argv, env, &Mode::Run, Path::new(&argv[0]))
    }

    pub(crate) fn execute_mode(
        argv: &[OsString],
        env: &[(OsString, OsString)],
        mode: &Mode,
        image: &Path,
    ) -> Result<i32, Error> {
        let mut command = Self::command(argv, env);
        let status = match mode {
            Mode::Run => hirsel_launch::execute(&mut command, image),
            Mode::Replay(export) => {
                hirsel_launch::services(image)?.direct(&mut command)?;
                crate::tape_cli::outputs::execute(&mut command, export.as_ref())
            }
        }
        .map_err(|e| format!("run execution {:?}: {e}", argv[0]))?;
        if !status.success() {
            eprintln!("hirsel: main {}", hirsel_launch::outcome_text(status));
        }
        Ok(match mode {
            Mode::Run => hirsel_launch::guest_exit(status),
            Mode::Replay(_) => status.code().unwrap_or(1),
        })
    }
}
