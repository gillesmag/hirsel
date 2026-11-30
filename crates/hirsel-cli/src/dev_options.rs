use super::*;

pub(super) struct Options {
    pub(super) name: String,
    pub(super) workspace: bool,
    pub(super) sdk: Vec<workspace::Output>,
    pub(super) timing: DevTiming,
    pub(super) server: PathBuf,
    pub(super) listen: SocketAddr,
    pub(super) backend: SocketAddr,
    pub(super) workdir: PathBuf,
    build: Vec<OsString>,
    limit: bool,
    net: bool,
    pub(super) arguments: Vec<String>,
    pub(super) store: Option<PathBuf>,
    pub(super) fresh: bool,
    pub(super) n_place: u64,
    pub(super) json: bool,
    pub(super) link: Option<SocketAddr>,
}

impl Options {
    pub(super) fn read(
        invocation: &Request<Opt>,
        server: PathBuf,
        name: String,
        workspace: bool,
        manifest: &hirsel_pkg::package_manifest::ManifestLaunch,
    ) -> Result<Self, Error> {
        use crate::launch_settings as settings;
        let mut settings = settings::Assignments::default();
        let mut timing_file = None;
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
                Opt::Setting(assignment) => settings.insert(assignment)?,
                _ => {}
            }
        }
        let mut options = Self {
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
            listen: ([127, 0, 0, 1], 7700).into(),
            backend: ([127, 0, 0, 1], 0).into(),
            build: Vec::new(),
            limit: false,
            net: false,
            arguments: invocation.arguments.clone(),
            store: None,
            fresh: false,
            n_place: settings::PLACE_DEFAULT_BYTES,
            json: false,
            link: None,
        };
        for option in invocation.options.iter().cloned() {
            let (flag, value) = match option {
                Opt::SettingsFile(_) | Opt::Setting(_) | Opt::DevMember(_) => continue,
                Opt::Json => {
                    options.json = true;
                    continue;
                }
                Opt::Listen(value) => {
                    options.listen = value.parse()?;
                    continue;
                }
                Opt::Store(value) => {
                    options.store = Some(PathBuf::from(value));
                    continue;
                }
                Opt::Link(value) => {
                    options.link = Some(value.parse()?);
                    continue;
                }
                Opt::Fresh => {
                    options.fresh = true;
                    continue;
                }
                Opt::Grant(value) => {
                    options.net |= value.starts_with("Net");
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
        settings.finish()?;
        options.limit = root.is_some();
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
        settings::check_place_budget(
            options.n_place,
            root.or(manifest.root_limit)
                .unwrap_or(settings::DEV_PLACE_ROOT),
        )?;
        if options.fresh && options.store.is_some() {
            return Err(
                "--fresh starts a dev-owned store; it cannot be combined with --store".into(),
            );
        }
        if !options.listen.ip().is_loopback() {
            return Err("dev listens on a loopback address".into());
        }
        if options.link.is_some_and(|link| !link.ip().is_loopback()) {
            return Err("dev link listens on a loopback address".into());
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
        if !self.limit && !inputs.has_root {
            use crate::launch_settings::{BUILD_ROOT, DEV_PLACE_ROOT};
            build.extend([
                "--set".into(),
                format!("{}={DEV_PLACE_ROOT}", BUILD_ROOT.key).into(),
            ]);
        }
        for grant in ["Clock", "Random", "Tasks", "Process", "Stderr"] {
            build.extend(["--grant".into(), grant.into()]);
        }
        if !self.net {
            build.extend(["--grant".into(), "Net=Listen 127.0.0.1/32 0-65535".into()]);
        }
        build
    }

    pub(super) fn build_args(
        &self,
        directory: &directory::Directory,
        output: &Path,
        inputs: &Sources,
    ) -> Result<Vec<String>, Error> {
        [
            OsString::from("build"),
            self.server.clone().into(),
            "--store".into(),
            directory.root.join("compiler").into(),
        ]
        .into_iter()
        .chain(self.grants(&directory.store, inputs))
        .chain(["--output".into(), output.into()])
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "dev build arguments must be UTF-8".into())
        })
        .collect()
    }
}
