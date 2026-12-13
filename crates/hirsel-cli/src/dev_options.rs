use super::*;

pub(super) struct Options {
    pub(super) name: String,
    pub(super) workspace: bool,
    pub(super) sdk: Vec<workspace::Output>,
    pub(super) timing: DevTiming,
    pub(super) server: PathBuf,
    pub(super) workdir: PathBuf,
    build: Vec<OsString>,
    pub(super) build_root: Option<u64>,
    pub(super) release_memory: Option<u64>,
    pub(super) retired_code_bytes: u64,
    net: bool,
    pub(super) exec: Vec<String>,
    pub(super) arguments: Vec<String>,
    pub(super) store: Option<PathBuf>,
    pub(super) fresh: bool,
    pub(super) n_place: u64,
    pub(super) desired_digest: Option<String>,
    pub(super) json: bool,
    pub(super) link: bool,
    pub(super) port: u16,
    pub(super) no_reload: bool,
    pub(super) platform_host: Option<PathBuf>,
    /// The compiler this dev session runs, whose identity admits its packed Places.
    pub(super) compiler: hirsel_core_ids::CompilerIdentity,
}

impl Options {
    pub(super) fn read(
        compiler: hirsel_core_ids::CompilerIdentity,
        invocation: &Request<Opt>,
        server: PathBuf,
        name: String,
        workspace: bool,
        manifest: &hirsel_pkg::package_manifest::ManifestLaunch,
    ) -> Result<Self, Error> {
        use crate::launch_settings as settings;
        let mut settings = settings::Assignments::default();
        let mut timing_file = None;
        let mut deploy_settings = Vec::new();
        for option in &invocation.options {
            match option {
                Opt::SettingsFile(path) => {
                    if timing_file.is_some() {
                        return Err("repeated --settings for dev".into());
                    }
                    timing_file = Some(hirsel_config_schema::read_file::<
                        hirsel_config_schema::host_v1::DevSession,
                    >(Path::new(path))?);
                }
                Opt::Setting(assignment)
                    if manifest.deploy.is_some()
                        && (assignment.starts_with("deploy.memory_bytes.")
                            || assignment.starts_with("deploy.target=")) =>
                {
                    deploy_settings.push(assignment.clone());
                }
                Opt::Setting(assignment) => settings.insert(assignment)?,
                _ => {}
            }
        }
        let desired = if manifest.deploy.is_some() {
            let path = server.join(hirsel_pkg::package_dir::MANIFEST);
            Some(hirsel_cli_launcher::operator_cli::config::group(
                &path,
                None,
                &deploy_settings,
            )?)
        } else {
            None
        };
        let mut options = Self {
            release_memory: desired.as_ref().and_then(|plan| plan.registration.memory),
            retired_code_bytes: settings
                .number(settings::MODULE_RETIRED)?
                .unwrap_or_else(|| settings::MODULE_RETIRED.default.unwrap()),
            desired_digest: desired
                .as_ref()
                .map(|plan| hirsel_core_ids::hex::encode(&plan.desired_digest)),
            timing: DevTiming::resolve(
                &mut settings,
                timing_file.as_ref().and_then(|s| s.host.dev.as_ref()),
            )?,
            workdir: if workspace {
                server.clone()
            } else {
                std::env::current_dir()?
            },
            server,
            name,
            workspace,
            sdk: Vec::new(),
            build: Vec::new(),
            build_root: None,
            net: false,
            exec: Vec::new(),
            arguments: {
                let args = invocation.arguments.clone();
                if let Some(plan) = desired {
                    merge_registration_args(args, &plan.registration.args)
                } else {
                    args
                }
            },
            store: None,
            fresh: false,
            n_place: settings::PLACE_DEFAULT_BYTES,
            json: false,
            link: false,
            port: 0,
            no_reload: false,
            platform_host: None,
            compiler,
        };
        for option in invocation.options.iter().cloned() {
            let (flag, value) = match option {
                Opt::SettingsFile(_) | Opt::Setting(_) | Opt::DevMember(_) | Opt::DevRecord => {
                    continue;
                }
                Opt::Json => {
                    options.json = true;
                    continue;
                }
                Opt::Store(value) => {
                    options.store = Some(PathBuf::from(value));
                    continue;
                }
                Opt::DevPort(value) => {
                    options.port = value
                        .parse()
                        .map_err(|_| "--port must be a whole number from 0 to 65535")?;
                    continue;
                }
                Opt::Link => {
                    options.link = true;
                    continue;
                }
                Opt::PlatformHost(value) => {
                    options.platform_host = Some(PathBuf::from(value));
                    continue;
                }
                Opt::Fresh => {
                    options.fresh = true;
                    continue;
                }
                Opt::NoReload => {
                    options.no_reload = true;
                    continue;
                }
                Opt::Grant(_) | Opt::Dir(_) if manifest.deploy.is_some() => {
                    return Err("a deployed Place declares grants in Program".into());
                }
                Opt::Grant(value) => {
                    options.net |= value.starts_with("Net");
                    if let Some(request) = value
                        .strip_prefix("Exec=")
                        .or_else(|| value.strip_prefix("InstalledExec="))
                    {
                        let request = hirsel_core_net::exec::Request::parse(request)?;
                        options
                            .exec
                            .push(format!("--hirsel-exec={}", request.text()));
                    } else if value == "Exec" {
                        return Err(hirsel_core_net::exec::GRANT_SYNTAX.into());
                    }
                    ("--grant", Some(value))
                }
                Opt::Dir(value) => ("--dir", Some(value)),
                Opt::Backend(value) => ("--backend", Some(value)),
                Opt::Libraries(value) => ("--libraries", Some(value)),
                Opt::Runtime(value) => ("--runtime", Some(value)),
                Opt::SourceCore => ("--source-core", None),
                Opt::SourceStd => ("--source-std", None),
            };
            options.build.push(flag.into());
            options.build.extend(value.map(OsString::from));
        }
        let place = settings.number(settings::PLACE_BYTES)?;
        options.n_place = settings::merge(settings::PLACE_BYTES.key, place, manifest.n_place)?
            .unwrap_or(settings::PLACE_DEFAULT_BYTES);
        let root = settings.number(settings::BUILD_ROOT)?;
        settings::require_loopback_cache_off(&mut settings)?;
        settings.finish()?;
        options.build_root = root;
        if let Some(bytes) = place {
            options.build.extend([
                "--set".into(),
                format!("{}={bytes}", settings::PLACE_BYTES.key).into(),
            ]);
        }
        if let Some(root) = root {
            options.build.extend([
                "--set".into(),
                format!("{}={root}", settings::BUILD_ROOT.key).into(),
            ]);
        }
        settings::check_bounds(&[
            (settings::PLACE_BYTES, options.n_place),
            (
                settings::BUILD_ROOT,
                root.or(manifest.root_limit)
                    .unwrap_or(settings::DEV_PLACE_ROOT),
            ),
        ])?;
        if options.fresh && options.store.is_some() {
            return Err(
                "--fresh starts a dev-owned store; it cannot be combined with --store".into(),
            );
        }
        Ok(options)
    }

    pub(super) fn validate_arguments(&self) -> Result<(), Error> {
        if self.arguments.iter().any(|arg| {
            arg == "--hirsel-install"
                || arg.starts_with("--hirsel-activation=")
                || arg.starts_with("--hirsel-held")
        }) {
            return Err("dev chooses the store activation; remove the launch selection from the program arguments".into());
        }
        Ok(())
    }

    /// Use the package's grants when it supplies them, or grant the dev
    /// listener and store. Read the package's root setting at each build.
    fn grants(&self, store: &Path, inputs: &Sources) -> Vec<OsString> {
        if inputs.has_grants {
            return self.build.clone();
        }
        let mut build = vec!["--dir".into(), store.into()];
        build.extend(self.build.iter().cloned());
        if self.build_root.is_none() && inputs.root_limit.is_none() {
            use crate::launch_settings::{BUILD_ROOT, DEV_PLACE_ROOT};
            build.extend([
                "--set".into(),
                format!("{}={DEV_PLACE_ROOT}", BUILD_ROOT.key).into(),
            ]);
        }
        for grant in ["Clock", "Random", "Telemetry", "Tasks", "Process", "Stderr"] {
            build.extend(["--grant".into(), grant.into()]);
        }
        if !self.net {
            build.extend(["--grant".into(), "Net=Listen 127.0.0.1/32 0-65535".into()]);
        }
        build
    }

    pub(super) fn exec_args(&self, inputs: &Sources) -> Vec<String> {
        inputs.exec.iter().chain(&self.exec).cloned().collect()
    }

    pub(super) fn build_args(
        &self,
        directory: &directory::Directory,
        output: &Path,
        inputs: &Sources,
    ) -> Result<Vec<String>, Error> {
        self.args(directory, output, inputs, &[])
    }

    /// Ask for a Place module in dev's code store. A program that needs its
    /// own process answers `Executable` instead.
    pub(super) fn module_args(
        &self,
        directory: &directory::Directory,
        output: &Path,
        inputs: &Sources,
    ) -> Result<Vec<String>, Error> {
        let module = [
            "--emit".into(),
            "module".into(),
            "--code-store".into(),
            directory.code().into(),
        ];
        self.args(directory, output, inputs, &module)
    }

    fn args(
        &self,
        directory: &directory::Directory,
        output: &Path,
        inputs: &Sources,
        emit: &[OsString],
    ) -> Result<Vec<String>, Error> {
        [
            OsString::from("build"),
            self.server.clone().into(),
            "--store".into(),
            directory.root.join("compiler").into(),
        ]
        .into_iter()
        .chain(self.grants(&directory.store.join("app"), inputs))
        .chain(emit.iter().cloned())
        .chain(["--output".into(), output.into()])
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "dev build arguments must be UTF-8".into())
        })
        .collect()
    }
}

/// Append declared registration arguments (such as repeatable `--origin` pairs and
/// boolean flags) without dropping odd arguments or duplicating existing flag pairs.
fn merge_registration_args(mut args: Vec<String>, registration: &[String]) -> Vec<String> {
    let mut i = 0;
    while i < registration.len() {
        if i + 1 < registration.len()
            && registration[i].starts_with("--")
            && !registration[i + 1].starts_with("--")
        {
            let pair = &registration[i..i + 2];
            if !args.windows(2).any(|existing| existing == pair) {
                args.extend_from_slice(pair);
            }
            i += 2;
        } else {
            if !args.iter().any(|existing| existing == &registration[i]) {
                args.push(registration[i].clone());
            }
            i += 1;
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::merge_registration_args;

    #[test]
    fn merge_registration_args_preserves_repeatable_origins_and_odd_flags() {
        let cli = vec![
            "--origin".into(),
            "http://127.0.0.1:8481".into(),
            "--origin".into(),
            "https://stage.example.test:5181".into(),
        ];
        let registration = vec![
            "--verbose".into(),
            "--origin".into(),
            "https://stage.example.test:5181".into(),
            "--origin".into(),
            "{origin}".into(),
            "--trace".into(),
        ];
        let merged = merge_registration_args(cli, &registration);
        assert_eq!(
            merged,
            vec![
                "--origin",
                "http://127.0.0.1:8481",
                "--origin",
                "https://stage.example.test:5181",
                "--verbose",
                "--origin",
                "{origin}",
                "--trace",
            ]
        );
    }
}
