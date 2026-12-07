//! Registry access sharing routes and accepted status heads for one command.
use crate::origin::Origin;
use crate::package_content::Library;
use crate::package_sources::Frame;
use crate::registry_route::Routes;
use crate::registry_verify::status::StatusReplay;
use hirsel_pkg::package_store::{Libraries, PackageStore, Transport};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Default)]
pub(crate) struct RegistryState {
    routes: Arc<OnceLock<Result<Routes, String>>>,
    statuses: Arc<Mutex<BTreeMap<Origin, Arc<StatusReplay>>>>,
    pub(crate) frame_workers: Option<usize>,
}

impl RegistryState {
    pub(crate) fn bind(
        &mut self,
        cli: hirsel_config_schema::launch::Assignments,
    ) -> Result<(), String> {
        if !cli.is_empty() {
            self.routes = Arc::new(OnceLock::from(Ok(Routes::load_with(cli)?)));
        }
        Ok(())
    }
}

pub struct Registry<'a> {
    cache: &'a PackageStore,
    transport: &'a Transport,
    state: &'a RegistryState,
}

impl<'a> Registry<'a> {
    pub(crate) fn new(
        cache: &'a PackageStore,
        transport: &'a Transport,
        state: &'a RegistryState,
    ) -> Self {
        Self {
            cache,
            transport,
            state,
        }
    }

    pub(crate) fn routes(&self) -> Result<&'a Routes, String> {
        self.state
            .routes
            .get_or_init(Routes::load)
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn package(
        &self,
        name: &str,
        pin: Option<&Origin>,
    ) -> Result<crate::registry_fetch::Client<'a>, String> {
        self.registry_client(|routes| match pin {
            Some(origin) => routes.for_pin(name, origin),
            None => routes.for_name(name),
        })
    }

    pub fn origins(&self) -> Result<BTreeSet<Origin>, String> {
        Ok(self.routes()?.origins())
    }

    pub fn scope(&self, scope: &str) -> Result<crate::registry_fetch::Client<'a>, String> {
        self.registry_client(|routes| routes.for_scope(scope))
    }

    fn registry_client(
        &self,
        select: impl FnOnce(&'a Routes) -> Result<&'a crate::registry_route::Route, String>,
    ) -> Result<crate::registry_fetch::Client<'a>, String> {
        let routes = self.routes()?;
        let route = select(routes)?;
        Ok(
            crate::registry_fetch::Client::new(routes, route, self.transport, self.cache.path())
                .with_read_only_cache(self.cache.read_only_cache()),
        )
    }

    /// This store and its clones belong to one resolver request. Frame workers
    /// share one accepted status head per serving route, including exact children.
    pub fn status_for(
        &self,
        client: &crate::registry_fetch::Client<'_>,
        now: u64,
        release: Option<&crate::registry_fetch::ReleaseHead<'_>>,
    ) -> Result<Arc<StatusReplay>, Box<dyn std::error::Error + Send + Sync>> {
        let mut statuses = self.state.statuses.lock().expect("registry status lock");
        let origin = client.route().origin();
        if let Some(replay) = statuses.get(origin) {
            return Ok(replay.clone());
        }
        let replay = Arc::new(client.status_replay(now, release)?);
        statuses.insert(origin.clone(), replay.clone());
        Ok(replay)
    }

    pub fn frame(
        &self,
        frame: &Frame<'_>,
        receive: impl FnMut(usize) -> io::Result<()>,
    ) -> Result<(Library, String), Box<dyn std::error::Error + Send + Sync>> {
        if self.transport.is_offline() {
            return Err("--offline does not fetch".into());
        }
        let carrier = self.package(&frame.carrier.name, Some(frame.origin))?;
        let routed;
        let client = if let Some(id) = frame.floor {
            routed = self.package(&id.name, None)?;
            &routed
        } else {
            &carrier
        };
        let replay = self.status_for(client, crate::registry_fetch::now()?, None)?;
        let library = client.frame(&replay, frame.id, frame.root, receive)?;
        Ok((library, format!("registry:{}", client.route().origin())))
    }

    pub fn fetch_frames(
        &self,
        frames: &[Frame<'_>],
        fetched: &mut BTreeSet<String>,
    ) -> Result<Libraries, Box<dyn std::error::Error>> {
        let mut libraries = Libraries::new();
        let next = std::sync::atomic::AtomicUsize::new(0);
        if frames.is_empty() {
            return Ok(libraries);
        }
        let workers = self
            .state
            .frame_workers
            .unwrap_or(self.routes()?.policy.workers);
        let mut results = std::thread::scope(|scope| {
            let worker = || {
                use std::sync::atomic::Ordering;
                let mut results = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(frame) = frames.get(index) else {
                        break;
                    };
                    let result = self.frame(frame, |_| Ok(()));
                    if result.is_err() {
                        // Every earlier request already has a worker. Finish
                        // those to preserve the resolver's first refusal.
                        next.fetch_max(frames.len(), Ordering::Relaxed);
                    }
                    results.push((index, result));
                }
                results
            };
            let jobs: Vec<_> = (0..frames.len().min(workers))
                .map(|_| scope.spawn(worker))
                .collect();
            jobs.into_iter()
                .flat_map(|job| job.join().expect("registry frame worker"))
                .collect::<Vec<_>>()
        });
        results.sort_unstable_by_key(|(index, _)| *index);
        for (index, result) in results {
            let frame = &frames[index];
            let (library, source) =
                result.map_err(|error| -> Box<dyn std::error::Error> { error })?;
            self.cache
                .install_entry(frame.root, &library.encoded)
                .map_err(|error| format!("{}: admitting {source}: {error}", frame.id))?;
            libraries.insert(frame.root, library);
            fetched.insert(source);
        }
        Ok(libraries)
    }
}
