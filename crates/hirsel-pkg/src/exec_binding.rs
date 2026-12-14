use hirsel_core_net::exec::Request;
use std::{path::PathBuf, process::Command};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum PolicyBase {
    Cwd,
    Workdir(PathBuf),
    Installed,
}

impl PolicyBase {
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
        let load = || match &self.base {
            PolicyBase::Workdir(dir) => self.request.load_from(dir),
            PolicyBase::Cwd | PolicyBase::Installed => self.request.load(),
        };
        self.policy
            .map_or_else(|| load().map(|policy| policy.digest), Ok)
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
