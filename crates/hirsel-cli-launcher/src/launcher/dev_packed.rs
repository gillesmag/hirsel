use super::*;
use crate::launcher::supervision::DevDirs;
use std::collections::BTreeMap;

/// How the Catalog's serving open ended.
pub enum Packing {
    Ready(PlaceReady),
    Refused(HostReply),
    Unproved(String),
}

/// The verdict on a candidate before publication.
pub enum PackedStage {
    Staged(u64, Vec<u8>),
    Cold,
    Refused(HostReply),
    Unproved(String),
}

/// Dev's packed serving (docs/spec/launch.md "Serving executor"): an in-process launcher
/// whose dev Catalog holds one group per App member, named by its exact member key, each on
/// its own persisted Place. One session's members share it. Each member's pack host serves
/// its Place with one resident Runner, in the member's own working directory, and the
/// ingress holds its Front on the member's listener. An edit stages the candidate in that
/// Runner and publishes it, with no process start, link or describe child.
pub struct Packed {
    launcher: Launcher<DevImages>,
    images: DevImages,
    members: BTreeMap<String, Serving>,
    /// Members whose serving child ended while no wait of theirs observed it, with its
    /// status, until [`Packed::ended`] takes it.
    ended: BTreeMap<String, Status>,
    timing: DevTiming,
    _staged: Option<tempfile::TempDir>,
}

/// One member's serving state.
#[derive(Default)]
struct Serving {
    /// The serving child, once a start of it opened.
    child: Option<Child>,
    desk: Option<PackedDesk>,
}

impl Packed {
    /// A launcher in `state` for a session of `members` App members, whose ingress is the
    /// platform host at `program`, or the one embedded in this executable. Each member is
    /// added with [`Packed::register`].
    pub fn start(
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        members: u64,
        program: Option<&Path>,
        timing: DevTiming,
        retired_code_bytes: u64,
        telemetry: dev_telemetry::Session,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (staged, program) = match program {
            Some(program) => (None, std::path::absolute(program)?),
            None => match embedded_host::stage()? {
                Some((directory, program)) => (Some(directory), program),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "the executable has no embedded platform host",
                    )
                    .into());
                }
            },
        };
        let state = private_dir(state.to_path_buf())?;
        let ingress = state.join("ingress");
        std::fs::create_dir_all(ingress.join("catalog"))?;
        let images = DevImages::default();
        let opened = images.clone();
        let mut launcher = Launcher::new_with(
            &state,
            None,
            Lifecycle::Leader,
            || Ok(opened),
            cgroup::delegated,
        )?;
        let front = Ingress::new(
            program.clone(),
            ingress,
            None,
            Vec::new(),
            launcher.sinks(),
            WAKE_WAITERS,
            true,
        );
        launcher.supervisor.supervise_ingress(front);
        let pack_host = crate::operator_cli::installed("pack_host")
            .map_err(|error| io::Error::other(error.to_string()))?;
        launcher.supervisor.retired_code_bytes = retired_code_bytes;
        launcher
            .supervisor
            .supervise_dev_pack_host(pack_host, state.clone());
        launcher.supervisor.dev_trace = Some(telemetry);
        launcher.start_package_catalog(compiler, &state, program, members)?;
        Ok(Self {
            launcher,
            images,
            members: BTreeMap::new(),
            ended: BTreeMap::new(),
            timing,
            _staged: staged,
        })
    }

    /// Register `member`, whose group serves on `listener` and whose Place runs in `workdir`
    /// with `app_dir` (its `<store>/app`) as its Store directory. Returns the Place the
    /// Catalog persisted for it, which a later session reads back whatever order its
    /// members register in.
    pub fn register(
        &mut self,
        member: &str,
        listener: &TcpListener,
        (workdir, app_dir): (&Path, &Path),
        stopped: impl Fn() -> bool,
    ) -> io::Result<u64> {
        self.launcher.supervisor.add_dev_member(
            member,
            DevDirs {
                workdir: workdir.to_owned(),
                store: app_dir.to_owned(),
            },
        );
        let place =
            self.launcher
                .register_package_member(member, listener, self.timing, &stopped)?;
        self.members.entry(member.to_owned()).or_default();
        Ok(place)
    }

    /// `member`'s persisted Place, once it registered.
    pub fn place(&self, member: &str) -> Option<u64> {
        self.launcher.dev.as_ref()?.place(member)
    }

    pub fn desk_endpoint(&self, member: &str) -> Option<DeskEndpoint> {
        self.members
            .get(member)?
            .desk
            .as_ref()
            .map(PackedDesk::endpoint)
    }

    fn serving(&mut self, member: &str) -> io::Result<&mut Serving> {
        self.members.get_mut(member).ok_or_else(|| {
            io::Error::other(format!("{member} is not a registered package dev member"))
        })
    }

    /// The member `child` serves, if any.
    fn member_of(&self, child: &Child) -> Option<String> {
        self.members
            .iter()
            .find(|(_, s)| s.child.as_ref() == Some(child))
            .map(|(member, _)| member.clone())
    }

    /// The launcher owns the packed control stream. Route desk replies even
    /// when a stage or publication is waiting for its own answer, and keep each member's
    /// serving end, whichever member's wait turned the launcher.
    fn events(&mut self) -> Vec<Event> {
        let events = self
            .launcher
            .dev
            .as_mut()
            .expect("package dev Catalog")
            .take_events();
        let mut kept = Vec::new();
        for event in events {
            match event {
                Event::Placed(child, HostReply::Desk(ask, pin, reply, _)) => {
                    if let Some(desk) = self
                        .members
                        .values_mut()
                        .find(|s| s.child.as_ref() == Some(&child))
                        .and_then(|s| s.desk.as_mut())
                    {
                        desk.answer(ask, pin, reply);
                    }
                }
                Event::Ended(child, end) => {
                    if let Some(member) = self.member_of(&child) {
                        self.members.insert(member.clone(), Serving::default());
                        self.ended.insert(member, end.status);
                    }
                    kept.push(Event::Ended(child, end));
                }
                event => kept.push(event),
            }
        }
        kept
    }

    /// Turn the launcher once without waiting.
    pub fn turn(&mut self) -> io::Result<()> {
        for serving in self.members.values_mut() {
            if let (Some(child), Some(desk)) = (&serving.child, &mut serving.desk) {
                desk.forward(|command| self.launcher.supervisor.send_command(child, command));
            }
        }
        self.launcher.turn(Duration::ZERO)?;
        self.launcher.supervisor.drain_dev_trace();
        self.events();
        Ok(())
    }

    /// Take the status `member`'s serving child ended with, once no wait of its own
    /// observed that end.
    pub fn ended(&mut self, member: &str) -> Option<Status> {
        self.ended.remove(member)
    }

    /// `member`'s serving child's next answer, or why it gave none.
    fn answer(
        &mut self,
        member: &str,
        child: &Child,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Result<HostReply, String>> {
        let deadline = Instant::now() + self.timing.ready;
        while !stopped() && Instant::now() < deadline {
            let mut answer = None;
            for event in self.events() {
                match event {
                    Event::Placed(c, reply)
                        if &c == child
                            && !matches!(
                                reply,
                                HostReply::WriteAck(_)
                                    | HostReply::WakeReport(_)
                                    | HostReply::Owed(_)
                                    | HostReply::Awake(_)
                                    | HostReply::HorizonTimeAsk(_)
                            ) =>
                    {
                        answer.get_or_insert(Ok(reply));
                    }
                    Event::Refused(c, why) if &c == child => {
                        self.serving(member)?.child = None;
                        answer.get_or_insert_with(|| Err(format!("start refused: {why:?}")));
                    }
                    Event::Ended(c, end) if &c == child => {
                        self.ended.remove(member);
                        answer.get_or_insert_with(|| Err(format!("place ended: {:?}", end.status)));
                    }
                    _ => {}
                }
            }
            if let Some(answer) = answer {
                return Ok(answer);
            }
            let wait = self
                .timing
                .poll
                .min(deadline.saturating_duration_since(Instant::now()));
            self.launcher.wait_turn(Some(wait))?;
        }
        Ok(Err("the place did not answer".into()))
    }

    /// Start `image` serving `member` over the Store at `activation` (0 for a new one), and
    /// select it once `validate` accepts its open report.
    pub fn open(
        &mut self,
        member: &str,
        image: Image,
        arguments: &[session::ServiceArg],
        (store, activation): (Option<StoreId>, u64),
        validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
        stopped: impl Fn() -> bool,
    ) -> io::Result<Packing> {
        self.stop(member)?;
        let digest = image.digest;
        let packed = image.place().is_some();
        self.images.insert(member, image);
        let mode = session::Mode::Serving(
            0,
            session::Serve {
                activation,
                idle: 0,
                candidate: None,
                store_id: store,
                witness: None,
                move_envelope: Vec::new(),
                // Each member's Place is its own pool, as the Catalog places it.
                room: session::ServingRoom::Required(if packed {
                    session::ResolvedRoom::Pool(session::PoolId::Static(member.into()))
                } else {
                    session::ResolvedRoom::Process
                }),
                horizon: Vec::new(),
                recipe: None,
                hub_bindings: Vec::new(),
                classes: Vec::new(),
            },
        );
        let child = self.launch(member, digest, arguments, mode, &stopped)?;
        let session::Role::Serving(_) = child.role else {
            return Err(io::Error::other("the Catalog approved another launch role"));
        };
        self.serving(member)?.child = Some(child.clone());
        let answer = self.answer(member, &child, &stopped)?;
        let ready = match answer {
            Ok(HostReply::Opened(ready)) => ready,
            Ok(
                reply @ (HostReply::Current(..)
                | HostReply::Refused(_)
                | HostReply::StoreMismatch(..)
                | HostReply::Deposed(..)),
            ) => {
                self.stop(member)?;
                return Ok(Packing::Refused(reply));
            }
            Ok(reply) => {
                self.stop(member)?;
                return Ok(Packing::Unproved(format!(
                    "unexpected open reply: {reply:?}"
                )));
            }
            Err(why) => {
                self.stop(member)?;
                return Ok(Packing::Unproved(why));
            }
        };
        if let Err(why) = validate(&ready) {
            self.stop(member)?;
            return Ok(Packing::Unproved(why.to_string()));
        }
        self.accept_store(member, &child, &ready, &stopped)?;
        self.images.retain(member, digest);
        Ok(Packing::Ready(ready))
    }

    /// Run `member`'s predecessor install on a dedicated child with a Catalog journal grant.
    pub fn install(
        &mut self,
        member: &str,
        image: Image,
        arguments: &[session::ServiceArg],
        (store, activation, predecessor): (StoreId, u64, [u8; 32]),
        stopped: impl Fn() -> bool,
    ) -> io::Result<Option<HostReply>> {
        self.stop(member)?;
        let digest = image.digest;
        self.images.insert(member, image);
        let mode = session::Mode::Install(
            0,
            session::InstallKind::Class {
                activation,
                store,
                binding: predecessor.to_vec(),
                candidate: Vec::new(),
                horizon: Vec::new(),
                recipe: None,
            },
            Vec::new(),
        );
        let child = self.launch(member, digest, arguments, mode, &stopped)?;
        self.serving(member)?.child = Some(child.clone());
        let result = self.answer(member, &child, &stopped)?;
        self.stop(member)?;
        match result {
            Ok(reply) => Ok(Some(reply)),
            Err(_) if stopped() => Ok(None),
            Err(why) => Err(io::Error::other(why)),
        }
    }

    fn launch(
        &mut self,
        member: &str,
        digest: [u8; 32],
        arguments: &[session::ServiceArg],
        mode: session::Mode,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Child> {
        let key = member.to_owned();
        let child = self
            .launcher
            .ask_package_catalog(
                member,
                |id| {
                    let args = arguments.to_vec();
                    Event::DevLaunch(id, key.clone(), digest.to_vec(), args, mode.clone())
                },
                self.timing,
                stopped,
            )?
            .child
            .ok_or_else(|| io::Error::other("the dev Catalog approved no launch"))?;
        if child.group.name != member {
            return Err(io::Error::other(format!(
                "the dev Catalog launched {member} into group {}",
                child.group.name
            )));
        }
        Ok(child)
    }

    fn accept_store(
        &mut self,
        member: &str,
        child: &Child,
        ready: &PlaceReady,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<()> {
        self.launcher.ask_package_catalog(
            member,
            |id| Event::DevAccept(id, child.clone(), ready.clone()),
            self.timing,
            stopped,
        )?;
        if self.timing.desk_timeline_bytes > 0 {
            self.launcher.supervisor.send_command(
                child,
                &HostCommand::DeskTimeline(self.timing.desk_timeline_bytes),
            );
        }
        self.serving(member)?.desk = Some(PackedDesk::new());
        Ok(())
    }

    /// Stage `image` over `member`'s serving Place's `activation`, whose Store holds
    /// `predecessor`. The caller records the verdict before it orders publication.
    pub fn stage(
        &mut self,
        member: &str,
        image: Image,
        (revision, target): (Vec<u8>, String),
        (store, activation, predecessor): (StoreId, u64, [u8; 32]),
        stopped: impl Fn() -> bool,
    ) -> io::Result<PackedStage> {
        let child = self
            .serving(member)?
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        let digest = image.digest;
        self.images.insert(member, image);
        let command = HostCommand::Stage {
            generation: [0; 32],
            revision,
            digest: digest.to_vec(),
            target,
            store,
            activation,
            predecessor: predecessor.to_vec(),
            max_pause_ms: self.timing.ready.as_millis() as u64,
        };
        self.launcher.ask_package_catalog(
            member,
            |id| Event::DevEdit(id, child.clone(), command.clone()),
            self.timing,
            &stopped,
        )?;
        let result = match self.answer(member, &child, &stopped)? {
            Ok(_) if self.serving(member)?.child.is_none() => {
                PackedStage::Unproved("the Place ended during stage".into())
            }
            Ok(HostReply::Staged(version, describe)) => PackedStage::Staged(version, describe),
            Ok(HostReply::Refused(why))
                if why == "the replacement names other grants than its head" =>
            {
                PackedStage::Cold
            }
            Ok(HostReply::Refused(why))
                if why == "the child has no live endpoint"
                    || why.starts_with("the pack host was lost") =>
            {
                PackedStage::Unproved(why)
            }
            Ok(reply @ (HostReply::InstallRefused(_) | HostReply::Refused(_))) => {
                PackedStage::Refused(reply)
            }
            Ok(reply) => PackedStage::Unproved(format!("{reply:?}")),
            Err(why) => PackedStage::Unproved(why),
        };
        if matches!(result, PackedStage::Refused(_) | PackedStage::Cold) {
            self.images.remove(member, digest);
        }
        Ok(result)
    }

    /// Stop `member`'s serving child, if one serves, and wait for its end.
    pub fn stop(&mut self, member: &str) -> io::Result<()> {
        let serving = self.serving(member)?;
        serving.desk = None;
        let Some(child) = serving.child.clone() else {
            return Ok(());
        };
        self.launcher.handle(Request::Stop(child.clone()));
        let deadline = Instant::now() + self.timing.stop_grace;
        while self.serving(member)?.child.is_some() && Instant::now() < deadline {
            self.turn()?;
            if self.ended.remove(member).is_some() {
                return Ok(());
            }
            self.launcher.wait_turn(Some(self.timing.poll))?;
        }
        if let Some(child) = self.serving(member)?.child.take() {
            self.launcher.handle(Request::Kill(child.clone()));
            let deadline = Instant::now() + self.timing.stop_grace;
            while Instant::now() < deadline {
                self.launcher.wait_turn(Some(self.timing.poll))?;
                if self
                    .events()
                    .iter()
                    .any(|e| matches!(e, Event::Ended(c, _) if c == &child))
                {
                    self.ended.remove(member);
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn publish(
        &mut self,
        member: &str,
        digest: [u8; 32],
        stopped: impl Fn() -> bool,
    ) -> io::Result<()> {
        let child = self
            .serving(member)?
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        self.launcher.ask_package_catalog(
            member,
            |id| Event::DevEdit(id, child.clone(), HostCommand::Published),
            self.timing,
            &stopped,
        )?;
        let deadline = Instant::now() + self.timing.ready;
        loop {
            for event in self.events() {
                match event {
                    Event::Placed(c, HostReply::Published) if c == child => {
                        self.images.retain(member, digest);
                        return Ok(());
                    }
                    Event::Placed(c, HostReply::Refused(why)) if c == child => {
                        return Err(io::Error::other(why));
                    }
                    Event::Ended(c, end) if c == child => {
                        self.ended.remove(member);
                        return Err(io::Error::other(format!("place ended: {:?}", end.status)));
                    }
                    _ => {}
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if stopped() || left.is_zero() {
                return Err(io::Error::other(
                    "the Place did not acknowledge publication",
                ));
            }
            self.launcher.wait_turn(Some(self.timing.poll.min(left)))?;
        }
    }

    /// The dedicated child or pack host that serves `member`'s Place.
    pub fn pid(&self, member: &str) -> libc::pid_t {
        self.members
            .get(member)
            .and_then(|s| s.child.as_ref())
            .and_then(|child| self.launcher.supervisor.serving_pid(child))
            .unwrap_or(0)
    }
}
