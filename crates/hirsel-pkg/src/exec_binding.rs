use hirsel_core_net::exec::Request;
use std::{path::PathBuf, process::Command};

#[derive(Clone, serde::Serialize)]
pub struct ExecBinding {
    pub request: Request,
    pub policy: Option<[u8; 32]>,
    pub workdir: Option<PathBuf>,
}

impl ExecBinding {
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

    pub fn refusal(&self) -> String {
        format!(
            "not granted: Exec[{}]: pass --grant 'Exec={}' to hirsel test",
            self.request.names.join(","),
            self.request.text()
        )
    }
}
