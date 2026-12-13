use hirsel_core_net::exec::Request;
use std::{path::PathBuf, process::Command};

/// Where a launch resolves a binding's policy file.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum PolicyBase {
    /// The launch's working directory (`Exec=FILE NAME`).
    Cwd,
    /// A directory the build names, or the inherited-slot marker.
    Workdir(PathBuf),
    /// The installation root of the running image (`InstalledExec=PATH NAME`).
    Installed,
}

impl PolicyBase {
    /// The base as the linked binding carries it: empty for the working directory,
    /// the directory's bytes, or the installed marker.
    pub fn encode(&self) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt;
        match self {
            Self::Cwd => Vec::new(),
            Self::Workdir(path) => path.as_os_str().as_bytes().to_vec(),
            Self::Installed => hirsel_core_ids::launch::INSTALLED_DIR_MARKER.into(),
        }
    }
}

#[derive(Clone, serde::Serialize)]
pub struct ExecBinding {
    pub request: Request,
    pub policy: Option<[u8; 32]>,
    pub base: PolicyBase,
}

impl ExecBinding {
    /// An `InstalledExec=PATH NAME` binding: `PATH` is a root-relative file.
    pub fn installed(request: Request) -> Result<Self, String> {
        if request.file == "." {
            return Err("InstalledExec `.` names the installation root, not a policy file".into());
        }
        if let Some(why) = hirsel_core_ids::launch::installed_path_problem(&request.file) {
            return Err(format!(
                "InstalledExec `{}` {why}",
                request.file.escape_default()
            ));
        }
        Ok(Self {
            request,
            policy: None,
            base: PolicyBase::Installed,
        })
    }

    pub fn digest(&self) -> Result<[u8; 32], String> {
        self.policy
            .map_or_else(|| self.request.load().map(|policy| policy.digest), Ok)
    }

    pub fn seal_policy(&mut self) -> Result<(), String> {
        self.policy = Some(self.digest()?);
        Ok(())
    }

    pub fn argument(&self) -> String {
        format!("--hirsel-exec={}", self.request.text())
    }

    pub fn approve(&self, command: &mut Command) {
        command.arg(self.argument());
    }

    /// The grant as `--grant` takes it.
    pub fn grant(&self) -> String {
        let kind = match self.base {
            PolicyBase::Installed => "InstalledExec",
            PolicyBase::Cwd | PolicyBase::Workdir(_) => "Exec",
        };
        format!("{kind}={}", self.request.text())
    }

    pub fn refusal(&self) -> String {
        format!(
            "not granted: Exec[{}]: pass --grant '{}' to hirsel test",
            self.request.names.join(","),
            self.grant()
        )
    }
}
