use super::*;

/// The package dev caller holds the listener. The Catalog still decides when a
/// group may use it and which generation may accept new connections.
pub(in crate::launcher) struct CatalogLink {
    listener: TcpListener,
    key: Option<String>,
    observed: Vec<Event>,
    pub(in crate::launcher) reply: Option<(u64, Option<Child>, String)>,
    request: u64,
}

impl CatalogLink {
    pub(super) fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.observed)
    }

    pub(in crate::launcher) fn bind(
        &self,
        supervisor: &mut ChildSupervisor,
        poll: &Readiness,
        group: Group,
    ) -> Event {
        match self.listener.try_clone() {
            Ok(listener) => supervisor.bind_listener(poll, group, listener, self.key.as_deref()),
            Err(error) => Event::BindFailed(group, error.to_string()),
        }
    }

    pub(in crate::launcher) fn observe(&mut self, event: &Event) {
        if matches!(
            event,
            Event::Placed(..) | Event::Refused(..) | Event::Ended(..)
        ) {
            self.observed.push(event.clone());
        }
    }
}

impl<I: Images> Launcher<I> {
    pub(in crate::launcher) fn emit(&mut self, event: Event) {
        if let Some(dev) = &mut self.dev {
            dev.observe(&event);
        }
        self.session.emit(event);
    }

    pub(in crate::launcher) fn bind_group(&mut self, group: Group, address: &str) {
        let event = if let Some(dev) = &self.dev
            && group.name == "dev"
        {
            dev.bind(&mut self.supervisor, &self.poll, group)
        } else {
            self.supervisor.bind(&self.poll, group, address)
        };
        self.emit(event);
    }

    pub(in crate::launcher) fn dev_result(&mut self, id: u64, child: Option<Child>, why: String) {
        if let Some(dev) = &mut self.dev {
            dev.reply = Some((id, child, why));
        }
    }
}

impl Launcher<DevImages> {
    pub(super) fn start_package_catalog(
        &mut self,
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        program: PathBuf,
        listener: &TcpListener,
        key: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut settings = crate::launch_settings::Assignments::default();
        let policy = crate::launch_settings::HostPolicy::resolve(&mut settings, None)?;
        let limits = admit::launcher_envelope(&mut settings, None)?;
        let bounds = crate::operator_cli::bounds::to_wire(&limits, policy, state)?;
        let profile = loopback::profile(&mut settings)?;
        admit::write_envelope(state, &limits, policy)?;
        self.start_local_bucket(state, &profile)?;
        let control_name = "launcher.sock";
        let directory = File::open(state)?;
        self.listen(crate::host::with_socket_path(
            &directory,
            Path::new(control_name),
            cli::bind_control,
        )?)?;
        let journal = crate::operator_cli::installed("fleet_janitor")?;
        // A crash can leave the Place's pin in the journal until its next open.
        // Allow a replacement to obtain a slot while that pin is still present.
        self.supervise_journal(journal, journal::Config::local(2)?, state.to_owned());
        self.dev = Some(CatalogLink {
            listener: listener.try_clone()?,
            key: key.map(str::to_owned),
            observed: Vec::new(),
            reply: None,
            request: 0,
        });
        self.supervise_catalog(
            program,
            state.to_owned(),
            control_name.into(),
            (hirsel_bundled::OPERATOR_SOCKET.into(), None),
            policy,
            bootstrap::CatalogSettings {
                compiler,
                bounds,
                max_places: 1,
                idle_ms: hirsel_config_schema::host_v1::DEFAULT_IDLE_MS,
                fleet_listen: None,
                fleet_region: None,
                streamed: true,
                mode: bootstrap::CatalogMode::PackageDev,
            },
        )?;
        // The founder and its Catalog exchange orders over private Unix sockets.
        let udp = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let address = udp.local_addr()?;
        drop(udp);
        self.start_founder(state, &address.to_string())
    }

    pub(super) fn ask_package_catalog(
        &mut self,
        request: impl Fn(u64) -> Event,
        timing: DevTiming,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Option<Child>> {
        let deadline = Instant::now() + timing.ready;
        let mut pending = None;
        let mut retry_at = Instant::now();
        while !stopped() && Instant::now() < deadline {
            let session = self.session.inventoried();
            if pending.is_some_and(|(_, sent_on)| Some(sent_on) != session) {
                pending = None;
            }
            if let Some(session) = session
                && pending.is_none()
                && Instant::now() >= retry_at
            {
                let link = self.dev.as_mut().expect("package dev Catalog");
                link.request += 1;
                let id = link.request;
                pending = Some((id, session));
                self.emit(request(id));
            }
            self.wait_turn(Some(timing.poll))?;
            if let Some(code) = self
                .bootstrap
                .as_ref()
                .and_then(bootstrap::Bootstrap::stopped)
            {
                return Err(io::Error::other(format!(
                    "the dev Catalog ended with status {code}"
                )));
            }
            if let Some((id, child, why)) =
                self.dev.as_mut().expect("package dev Catalog").reply.take()
                && pending.is_some_and(|(seq, sent_on)| {
                    seq == id && self.session.inventoried() == Some(sent_on)
                })
            {
                match why.as_str() {
                    "" => return Ok(child),
                    "busy" => {
                        retry_at = Instant::now() + timing.poll;
                        pending = None;
                    }
                    _ => return Err(io::Error::other(why)),
                }
            }
        }
        Err(io::Error::other(
            "the dev Catalog did not approve the request",
        ))
    }
}
