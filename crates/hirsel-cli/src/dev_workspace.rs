use super::{
    Error, LOOPBACK, Options, STOP, channel::DevChannel, control, directory, proxy, serve_place,
    session,
};
use crate::cli_tools::place_starter;
use hirsel_cli_args::{DevOption as Opt, Request};
use hirsel_config_schema::pkg_v1::{DevArgument, DevPlace, DevSdk};
use hirsel_pkg::{package_dir::MANIFEST, package_manifest::Manifest};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{SocketAddr, TcpListener},
    path::{Component, Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    thread,
};

pub(super) struct Output {
    language: DevSdk,
    path: PathBuf,
}

impl Output {
    fn resolve(root: &Path, language: DevSdk, store: Option<&Path>) -> Result<Self, Error> {
        let (DevSdk::Swift(path) | DevSdk::Ts(path)) = &language;
        let relative = Path::new(path);
        if path.is_empty()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(part) if part != ".hirsel-dev"))
        {
            return Err(
                format!("dev SDK output {path:?} must be a workspace-relative directory").into(),
            );
        }
        let supplied = root.join(relative);
        if supplied.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(format!("dev SDK output {} is a symlink", supplied.display()).into());
        }
        let path = directory::resolve(&supplied)?;
        if !path.starts_with(root)
            || path == root
            || path
                .strip_prefix(root)?
                .components()
                .any(|part| part.as_os_str() == ".hirsel-dev")
        {
            return Err(format!("dev SDK output {} leaves its workspace", path.display()).into());
        }
        if let Some(store) = store {
            directory::check_overlap(&path, &directory::resolve(&std::path::absolute(store)?)?)?;
        }
        Ok(Self { language, path })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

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

/// A served dev edge: one listener whose request paths reach members.
struct Edge {
    name: String,
    /// Path prefix to the dev member it reaches.
    routes: Vec<(String, String)>,
}

struct Plan {
    members: Vec<Member>,
    edges: Vec<Edge>,
}

fn plan(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<Plan, Error> {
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
        Some((
            workspace.dev?,
            workspace.dev_edges,
            workspace.members,
            m.package.is_some(),
        ))
    });
    let Some((places, edges, members, root_package)) = config else {
        if !selected.is_empty() {
            return Err("--member requires a workspace dev declaration".into());
        }
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let launch = hirsel_pkg::package_workspace::launch_settings(&root)?;
        let starter = launch.deploy.is_some() && place_starter::is_local(&root);
        let mut options = Options::read(compiler, &invocation, root, name, false, &launch)?;
        let arguments = if starter {
            options.sdk.push(Output::resolve(
                &options.server,
                DevSdk::Ts(place_starter::SDK_OUTPUT.into()),
                options.store.as_deref(),
            )?);
            vec![
                DevArgument::Literal("--origin".into()),
                DevArgument::Origin(options.name.clone()),
            ]
        } else {
            Vec::new()
        };
        return Ok(Plan {
            members: vec![Member { options, arguments }],
            edges: Vec::new(),
        });
    };
    if places.is_empty() {
        return Err("workspace dev declares no Places".into());
    }
    // Resolve the declared workspace before following any member spelling.
    let workspace = hirsel_pkg::package_workspace::Workspace::discover_for(&root, false)?
        .ok_or("dev requires a workspace")?;
    let all = selected.is_empty();
    let declared: BTreeSet<String> = places.iter().map(|(name, _)| name.clone()).collect();
    let mut result = Vec::new();
    let mut outputs: Vec<PathBuf> = Vec::new();
    for (
        name,
        DevPlace {
            workdir,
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
            compiler,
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
        for language in sdk.unwrap_or_default() {
            let output = Output::resolve(&root, language, options.store.as_deref())?;
            for existing in &outputs {
                directory::check_overlap(&output.path, existing)?;
            }
            outputs.push(output.path.clone());
            options.sdk.push(output);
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
            .any(|o| matches!(o, Opt::Link | Opt::Store(_)))
    {
        return Err("--link and --store require one selected dev Place".into());
    }
    if result.len() > 1
        && invocation
            .options
            .iter()
            .any(|option| matches!(option, Opt::DevPort(_)))
    {
        return Err("--port requires one selected dev Place".into());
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
    // An edge serves when every member it routes to is selected, and is left
    // out when none is. A partly selected edge would answer some paths with 404.
    let mut served = Vec::new();
    for (name, routes) in edges {
        let mut unselected = Vec::new();
        for (_, member) in &routes {
            if !declared.contains(member) {
                return Err(
                    format!("dev edge {name:?} routes to unknown member {member:?}").into(),
                );
            }
            if !result.iter().any(|m| &m.options.name == member) {
                unselected.push(member);
            }
        }
        if unselected.is_empty() {
            served.push(Edge { name, routes });
        } else if unselected.len() < routes.len() {
            let member = unselected[0];
            return Err(format!("dev edge {name:?} routes to unselected member {member:?}").into());
        }
    }
    Ok(Plan {
        members: result,
        edges: served,
    })
}

pub(super) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<i32, Error> {
    let Plan { members, edges } = plan(compiler, invocation)?;
    let json = members.first().is_some_and(|member| member.options.json);
    let bind = |name: &str, port| {
        let address = SocketAddr::new(LOOPBACK.ip(), port);
        TcpListener::bind(address).map_err(|error| format!("{name}: listen on {address}: {error}"))
    };
    let mut addresses = BTreeMap::<String, SocketAddr>::new();
    let mut workers = Vec::new();
    let mut backends = BTreeMap::new();
    for member in members {
        let options = &member.options;
        let public = bind(&options.name, options.port)?;
        let backend = bind(&options.name, 0)?;
        let current = session::Releases::for_member(&options.name);
        let channel = DevChannel::new();
        let route_channel = (!options.no_reload).then(|| channel.clone());
        addresses.insert(options.name.clone(), public.local_addr()?);
        backends.insert(
            options.name.clone(),
            (backend.local_addr()?, Arc::clone(&current), route_channel),
        );
        workers.push((
            member,
            public,
            backend,
            current,
            channel,
            serde_json::Map::new(),
        ));
    }
    let mut fronts = Vec::new();
    for edge in &edges {
        let listener = bind(&edge.name, 0)?;
        let address = listener.local_addr()?;
        addresses.insert(edge.name.clone(), address);
        for (member, .., member_edges) in &mut workers {
            if edge.routes.iter().any(|(_, m)| m == &member.options.name) {
                member_edges.insert(edge.name.clone(), address.to_string().into());
            }
        }
        let mut routes: Vec<session::Route> = edge
            .routes
            .iter()
            .map(|(prefix, member)| {
                let (backend, current, channel) = &backends[member];
                session::Route {
                    prefix: prefix.clone(),
                    backend: *backend,
                    current: Arc::clone(current),
                    channel: channel.clone(),
                    automatic: false,
                }
            })
            .collect();
        for (member, (backend, current, channel)) in &backends {
            if let Some(key) = crate::launcher::place_key(member) {
                let prefix = format!("/place/{key}");
                if !edge.routes.iter().any(|(path, _)| path == &prefix) {
                    routes.push(session::Route {
                        prefix,
                        backend: *backend,
                        current: Arc::clone(current),
                        channel: channel.clone(),
                        automatic: true,
                    });
                }
            }
        }
        fronts.push((edge.name.as_str(), listener, routes));
    }
    for (member, ..) in &mut workers {
        let options = &mut member.options;
        let peer = |peer: &str| {
            addresses
                .get(peer)
                .copied()
                .ok_or_else(|| format!("{}: peer {peer:?} is not selected", options.name))
        };
        let mut arguments = Vec::new();
        for argument in member.arguments.drain(..) {
            arguments.push(match argument {
                DevArgument::Literal(text) => text,
                DevArgument::Peer(name) => peer(&name)?.to_string(),
                DevArgument::Origin(name) => format!("http://{}", peer(&name)?),
            });
        }
        let own = addresses[&options.name];
        arguments.extend(
            options
                .arguments
                .drain(..)
                .map(|argument| match argument.as_str() {
                    "{listen}" => own.to_string(),
                    "{origin}" => format!("http://{own}"),
                    _ => argument,
                }),
        );
        options.arguments = arguments;
        options.validate_arguments()?;
    }
    let mut proxies = Vec::new();
    for (name, listener, routes) in fronts {
        let address = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        proxies.push(proxy::Proxy::start(
            listener,
            proxy::Front::Edge(Arc::from(routes)),
        )?);
        control::announce_edge(json, name, address)?;
    }
    let result = serve_members(workers);
    for proxy in proxies {
        proxy.stop()?;
    }
    result
}

type Worker = (
    Member,
    TcpListener,
    TcpListener,
    session::Current,
    DevChannel,
    serde_json::Map<String, serde_json::Value>,
);

fn serve_members(mut workers: Vec<Worker>) -> Result<i32, Error> {
    let first = workers.pop().expect("a nonempty selection");
    thread::scope(|scope| {
        let mut threads = Vec::new();
        for worker in workers {
            let started = thread::Builder::new()
                .name(worker.0.options.name.clone())
                .spawn_scoped(scope, move || run_member(worker));
            match started {
                Ok(worker) => threads.push(worker),
                Err(error) => {
                    STOP.store(true, Ordering::Relaxed);
                    return Err(error.into());
                }
            }
        }
        // Keep the terminal thread as the parent of the one-Place session.
        let mut results = vec![run_member(first)];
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
    (member, public, backend, current, channel, edges): Worker,
) -> Result<i32, (bool, String)> {
    struct StopSession;
    impl Drop for StopSession {
        fn drop(&mut self) {
            STOP.store(true, Ordering::Relaxed);
        }
    }
    let _stop = StopSession;
    let name = member.options.name.clone();
    serve_place(
        member.options,
        public,
        backend,
        current,
        channel,
        edges.into(),
    )
    .map_err(|error| (error.is::<super::HeldStore>(), format!("{name}: {error}")))
}
