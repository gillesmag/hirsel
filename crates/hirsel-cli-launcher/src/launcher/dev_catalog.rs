use super::*;
use std::collections::BTreeMap;

/// A package dev request's answer (`DevResult`): the child it started, the refusal text
/// ("" when accepted) and the member's persisted Place, whenever the request names a
/// registered member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevReply {
    pub child: Option<Child>,
    pub error: String,
    pub place: Option<u64>,
}

/// One App member of the dev session: its group is named by its exact member key.
struct Member {
    listener: TcpListener,
    /// The member's `/place/` route, when its key is routable.
    route: Option<String>,
    /// The Place the Catalog persisted for the member, once it answered for it.
    place: Option<u64>,
}

/// The package dev caller holds each member's listener. The Catalog still decides when a
/// member's group may use it and which generation may accept new connections.
pub(in crate::launcher) struct CatalogLink {
    members: BTreeMap<String, Member>,
    observed: Vec<Event>,
    pub(in crate::launcher) reply: Option<(u64, DevReply)>,
    request: u64,
}

impl CatalogLink {
    pub(super) fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.observed)
    }

    /// The Place the Catalog persisted for `member`, once it answered a request for it.
    pub(super) fn place(&self, member: &str) -> Option<u64> {
        self.members.get(member).and_then(|m| m.place)
    }

    fn bind(&self, supervisor: &mut ChildSupervisor, poll: &Readiness, group: Group) -> Event {
        let member = &self.members[&group.name];
        match member.listener.try_clone() {
            Ok(listener) => {
                supervisor.bind_listener(poll, group, listener, member.route.as_deref())
            }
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

    /// Record `member`'s Place from an answer. A member's Place is fixed when it registers,
    /// so an answer naming another one for it is refused.
    fn settle(&mut self, member: &str, reply: &DevReply) -> io::Result<()> {
        let known = self.members.get_mut(member).expect("registered member");
        match (known.place, reply.place) {
            (Some(held), Some(place)) if held != place => Err(io::Error::other(format!(
                "the dev Catalog moved member {member} from Place {held} to {place}"
            ))),
            (_, Some(place)) => {
                known.place = Some(place);
                Ok(())
            }
            (_, None) if reply.error.is_empty() => Err(io::Error::other(format!(
                "the dev Catalog accepted member {member} without its Place"
            ))),
            (_, None) => Ok(()),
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
            && dev.members.contains_key(&group.name)
        {
            dev.bind(&mut self.supervisor, &self.poll, group)
        } else {
            self.supervisor.bind(&self.poll, group, address)
        };
        self.emit(event);
    }

    pub(in crate::launcher) fn dev_result(
        &mut self,
        id: u64,
        child: Option<Child>,
        error: String,
        place: Option<u64>,
    ) {
        if let Some(dev) = &mut self.dev {
            dev.reply = Some((
                id,
                DevReply {
                    child,
                    error,
                    place,
                },
            ));
        }
    }
}

impl Launcher<DevImages> {
    pub(super) fn start_package_catalog(
        &mut self,
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        program: PathBuf,
        members: u64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if members == 0 {
            return Err("a package dev session has at least one member".into());
        }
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
        // The launcher binds the operator listener owner-only, as it binds its own.
        let operator = crate::host::with_socket_path(
            &directory,
            Path::new(hirsel_bundled::OPERATOR_SOCKET),
            |path| bootstrap::Operator::new(cli::bind_control(path)?),
        )?;
        let journal = crate::operator_cli::installed("fleet_janitor")?;
        // Each member serves one Place. A crash can leave a Place's pin in the journal until
        // its next open: allow each a replacement slot while that pin is still present.
        let slots = members
            .checked_mul(2)
            .ok_or("too many package dev members")?;
        self.supervise_journal(journal, journal::Config::local(slots)?, state.to_owned());
        self.dev = Some(CatalogLink {
            members: BTreeMap::new(),
            observed: Vec::new(),
            reply: None,
            request: 0,
        });
        self.supervise_catalog(
            program,
            state.to_owned(),
            control_name.into(),
            (hirsel_bundled::OPERATOR_SOCKET.into(), Some(operator)),
            policy,
            bootstrap::CatalogSettings {
                compiler,
                bounds,
                max_places: members,
                idle_ms: hirsel_config_schema::host_v1::DEFAULT_IDLE_MS,
                fleet_listen: None,
                fleet_region: None,
                streamed: true,
                mode: bootstrap::CatalogMode::PackageDev,
            },
        )?;
        let udp = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let address = udp.local_addr()?;
        drop(udp);
        self.start_founder(state, &address.to_string())
    }

    /// Add `member`, whose group is named by its exact member key, with the listener its
    /// group serves on, and register it with the Catalog. Returns the member's persisted
    /// Place.
    pub(super) fn register_package_member(
        &mut self,
        member: &str,
        listener: &TcpListener,
        timing: DevTiming,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<u64> {
        let address = listener.local_addr()?.to_string();
        let link = self.dev.as_mut().expect("package dev Catalog");
        if !link.members.contains_key(member) {
            link.members.insert(
                member.to_owned(),
                Member {
                    listener: listener.try_clone()?,
                    route: super::place_key(member).map(str::to_owned),
                    place: None,
                },
            );
        }
        let key = member.to_owned();
        self.ask_package_catalog(
            member,
            |id| Event::DevRegister(id, key.clone(), address.clone()),
            timing,
            stopped,
        )?;
        let link = self.dev.as_ref().expect("package dev Catalog");
        Ok(link
            .place(member)
            .expect("an accepted member has its Place"))
    }

    /// Send the request `request` builds for `member` until the Catalog answers it. A busy
    /// Catalog is asked again; any other refusal is the error.
    pub(super) fn ask_package_catalog(
        &mut self,
        member: &str,
        request: impl Fn(u64) -> Event,
        timing: DevTiming,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<DevReply> {
        if !self
            .dev
            .as_ref()
            .expect("package dev Catalog")
            .members
            .contains_key(member)
        {
            return Err(io::Error::other(format!(
                "{member} is not a registered package dev member"
            )));
        }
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
            if let Some((id, reply)) = self.dev.as_mut().expect("package dev Catalog").reply.take()
                && pending.is_some_and(|(seq, sent_on)| {
                    seq == id && self.session.inventoried() == Some(sent_on)
                })
            {
                let link = self.dev.as_mut().expect("package dev Catalog");
                link.settle(member, &reply)?;
                match reply.error.as_str() {
                    "" => return Ok(reply),
                    "busy" => {
                        retry_at = Instant::now() + timing.poll;
                        pending = None;
                    }
                    _ => return Err(io::Error::other(reply.error)),
                }
            }
        }
        Err(io::Error::other(
            "the dev Catalog did not approve the request",
        ))
    }
}

#[cfg(test)]
#[path = "dev_catalog_laws.rs"]
mod laws;
