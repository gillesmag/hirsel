use super::{Error, Options, STOP, directory, serve_place};
use hirsel_cli_args::{DevOption as Opt, Request};
use hirsel_config_schema::pkg_v1::{DevArgument, DevPlace, DevSdk};
use hirsel_pkg::{package_dir::MANIFEST, package_manifest::Manifest};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{SocketAddr, TcpListener},
    path::{Component, Path, PathBuf},
    sync::atomic::Ordering,
    thread,
};

pub(super) struct Output {
    language: DevSdk,
    path: PathBuf,
}

impl Output {
    pub(super) fn write(&self, description: &hirsel_sdk::Describe) -> Result<(), Error> {
        let frame = hirsel_bundled::FRAME_SCHEMA;
        match self.language {
            DevSdk::Ts(_) => hirsel_sdk::write_with_frame(description, frame, &self.path),
            DevSdk::Swift(_) => hirsel_sdk::write_swift_remote(description, frame, &self.path),
        }
        .map_err(|error| format!("{}: {error}", self.path.display()).into())
    }
}

struct Member {
    options: Options,
    arguments: Vec<DevArgument>,
}

fn plan(invocation: Request<Opt>) -> Result<Vec<Member>, Error> {
    let root = fs::canonicalize(invocation.positional.as_deref().unwrap_or("."))?;
    let file = hirsel_pkg::package_workspace::read_manifest(&fs::File::open(&root)?, &root)?;
    let manifest = file
        .map(|file| Manifest::parse(&file.bytes, &root.join(MANIFEST)))
        .transpose()?;
    let mut selected = BTreeSet::new();
    for flag in &invocation.options {
        if let Opt::DevMember(name) = flag
            && !selected.insert(name.clone())
        {
            return Err(format!("repeated dev member {name:?}").into());
        }
    }
    let config = manifest.and_then(|m| {
        let workspace = m.workspace?;
        Some((workspace.dev?, workspace.members, m.package.is_some()))
    });
    let Some((places, members, root_package)) = config else {
        if !selected.is_empty() {
            return Err("--member requires a workspace dev declaration".into());
        }
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let launch = hirsel_pkg::package_workspace::launch_settings(&root)?;
        return Ok(vec![Member {
            options: Options::read(&invocation, root, name, false, &launch)?,
            arguments: Vec::new(),
        }]);
    };
    if places.is_empty() {
        return Err("workspace dev declares no Places".into());
    }
    // Resolve the declared workspace before following any member spelling.
    let workspace = hirsel_pkg::package_workspace::Workspace::discover_for(&root, false)?
        .ok_or("dev requires a workspace")?;
    let all = selected.is_empty();
    let mut result = Vec::new();
    let mut outputs: Vec<PathBuf> = Vec::new();
    for (
        name,
        DevPlace {
            workdir,
            listen,
            backend_listen,
            sdk,
            arguments,
        },
    ) in places
    {
        if !(root_package && name == "." || members.contains(&name)) {
            return Err(format!("dev Place {name:?} is not a workspace member").into());
        }
        if !all && !selected.remove(&name) {
            continue;
        }
        let server = fs::canonicalize(root.join(&name))?;
        let relative = server.strip_prefix(&root)?;
        let member = workspace
            .members
            .values()
            .find(|m| m.directory == relative)
            .ok_or_else(|| format!("dev Place {name:?} has no package"))?;
        let mut options = Options::read(
            &invocation,
            server,
            name.clone(),
            true,
            &member.package.launch,
        )?;
        if let Some(workdir) = workdir {
            let path = root.join(workdir).canonicalize()?;
            if !path.starts_with(&root) || !path.is_dir() {
                return Err(format!(
                    "dev Place {name:?} requires a working directory inside the workspace"
                )
                .into());
            }
            options.workdir = path;
        }
        let override_listen = invocation
            .options
            .iter()
            .any(|o| matches!(o, Opt::Listen(_)));
        if !override_listen {
            options.listen = listen.as_deref().unwrap_or("127.0.0.1:0").parse()?;
        }
        if let Some(address) = backend_listen {
            options.backend = address.parse()?;
        }
        if !options.listen.ip().is_loopback() || !options.backend.ip().is_loopback() {
            return Err(format!("dev Place {name:?} must listen on loopback").into());
        }
        for language in sdk.unwrap_or_default() {
            let (DevSdk::Swift(path) | DevSdk::Ts(path)) = &language;
            let relative = Path::new(path);
            if path.is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(part) if part != ".hirsel-dev"))
            {
                return Err(format!(
                    "dev SDK output {path:?} must be a workspace-relative directory"
                )
                .into());
            }
            let supplied = root.join(relative);
            if supplied.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err(format!("dev SDK output {} is a symlink", supplied.display()).into());
            }
            let path = directory::resolve(&supplied)?;
            if !path.starts_with(&root)
                || path == root
                || path
                    .strip_prefix(&root)?
                    .components()
                    .any(|part| part.as_os_str() == ".hirsel-dev")
            {
                return Err(
                    format!("dev SDK output {} leaves its workspace", path.display()).into(),
                );
            }
            if let Some(store) = &options.store {
                directory::check_overlap(
                    &path,
                    &directory::resolve(&std::path::absolute(store)?)?,
                )?;
            }
            for existing in &outputs {
                directory::check_overlap(&path, existing)?;
            }
            outputs.push(path.clone());
            options.sdk.push(Output { language, path });
        }
        result.push(Member {
            options,
            arguments: arguments.unwrap_or_default(),
        });
    }
    if let Some(name) = selected.first() {
        return Err(format!("unknown dev member {name:?}").into());
    }
    if result.len() > 1 && !invocation.arguments.is_empty() {
        return Err("program arguments require one selected dev Place; select --member or declare each Place's arguments in workspace.dev".into());
    }
    if result.len() > 1
        && invocation
            .options
            .iter()
            .any(|o| matches!(o, Opt::Listen(_) | Opt::Link(_) | Opt::Store(_)))
    {
        return Err("--listen, --link and --store require one selected dev Place".into());
    }
    for member in &result {
        for output in &outputs {
            if member.options.server.starts_with(output) {
                return Err(
                    format!("SDK output {} contains a Place directory", output.display()).into(),
                );
            }
        }
    }
    Ok(result)
}

pub(super) fn run(invocation: Request<Opt>) -> Result<i32, Error> {
    let members = plan(invocation)?;
    let bind = |name: &str, address: SocketAddr| {
        TcpListener::bind(address).map_err(|error| format!("{name}: listen {address}: {error}"))
    };
    let mut fixed = BTreeMap::new();
    for member in &members {
        for address in [member.options.listen, member.options.backend] {
            if address.port() != 0 {
                fixed.insert(address, bind(&member.options.name, address)?);
            }
        }
    }
    let mut listener = |name: &str, address| match fixed.remove(&address) {
        Some(reserved) => Ok(reserved),
        None => bind(name, address),
    };
    let mut addresses = BTreeMap::<String, SocketAddr>::new();
    let mut workers = Vec::new();
    for member in members {
        let options = &member.options;
        let public = listener(&options.name, options.listen)?;
        let backend = listener(&options.name, options.backend)?;
        addresses.insert(options.name.clone(), public.local_addr()?);
        workers.push((member, public, backend));
    }
    for (member, _, _) in &mut workers {
        let options = &mut member.options;
        let mut arguments = Vec::new();
        for argument in member.arguments.drain(..) {
            arguments.push(match argument {
                DevArgument::Literal(text) => text,
                DevArgument::Peer(peer) => addresses
                    .get(&peer)
                    .ok_or_else(|| format!("{}: peer {peer:?} is not selected", options.name))?
                    .to_string(),
            });
        }
        arguments.append(&mut options.arguments);
        options.arguments = arguments;
        options.validate_arguments()?;
    }
    let (first, public, backend) = workers.pop().expect("a nonempty selection");
    thread::scope(|scope| {
        let mut threads = Vec::new();
        for (member, public, backend) in workers {
            let started = thread::Builder::new()
                .name(member.options.name.clone())
                .spawn_scoped(scope, move || run_member(member, public, backend));
            match started {
                Ok(worker) => threads.push(worker),
                Err(error) => {
                    STOP.store(true, Ordering::Relaxed);
                    return Err(error.into());
                }
            }
        }
        // Keep the terminal thread as the parent of the one-Place session.
        let mut results = vec![run_member(first, public, backend)];
        for worker in threads {
            results.push(worker.join().map_err(|_| "dev worker panicked")?);
        }
        let mut code = 0;
        for result in results {
            match result {
                Ok(status) => code = code.max(status),
                Err((true, _)) => return Err(super::HeldStore.into()),
                Err((false, message)) => return Err(message.into()),
            }
        }
        Ok(code)
    })
}

fn run_member(
    member: Member,
    public: TcpListener,
    backend: TcpListener,
) -> Result<i32, (bool, String)> {
    struct StopSession;
    impl Drop for StopSession {
        fn drop(&mut self) {
            STOP.store(true, Ordering::Relaxed);
        }
    }
    let _stop = StopSession;
    let name = member.options.name.clone();
    serve_place(member.options, public, backend)
        .map_err(|error| (error.is::<super::HeldStore>(), format!("{name}: {error}")))
}
