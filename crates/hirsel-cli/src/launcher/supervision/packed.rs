//! Packed serving children (docs/spec/launch.md "Serving executor"). A packed
//! child has the identity, lifecycle stream and Front stream of a dedicated one,
//! and no process of its own: the launcher orders its start, stop and kill from
//! the pack host, which reports its end. Losing the pack host ends every child it
//! served without a clean report. A replacement is registered and published by
//! the pack host; the launcher relays the host session's Stage and Published
//! commands to the Place's head only after the pack host has taken each step.
use super::super::pack_host::{Notice, ORDER_FD, Order, Stage, Start, WORKER};
use super::super::store_open::ServingOpen;
use super::super::{above_launch_slots, wait_pid};
use super::{
    Child, ChildNotice, ChildSupervisor, Conn, HostCommand, HostReply, Image, Launch, Mode,
    PreparedChild, Readiness, ReadyEvent, Refusal, Status, Watch, spawn,
};
use crate::launcher::session::{Selection, Wire};
use crate::resident::wire::write_message;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;

struct Running {
    process: spawn::Spawned,
    exit: Watch,
    orders: Conn,
}

/// The pack host process of this executable, started with the first packed child.
pub(in crate::launcher) struct PackHost {
    program: PathBuf,
    cwd: PathBuf,
    running: Option<Running>,
    /// Starts the pack host has not answered.
    starting: FxHashMap<Child, PreparedChild>,
    serving: FxHashSet<Child>,
    /// Stage and Published commands whose step the pack host has not answered,
    /// in the order it was asked.
    relays: VecDeque<(Child, HostCommand)>,
}

impl PackHost {
    pub(in crate::launcher) fn new(program: PathBuf, cwd: PathBuf) -> Self {
        Self {
            program,
            cwd,
            running: None,
            starting: FxHashMap::default(),
            serving: FxHashSet::default(),
            relays: VecDeque::new(),
        }
    }

    pub(super) fn starting(&self, child: &Child) -> bool {
        self.starting.contains_key(child)
    }

    fn holds(&self, child: &Child) -> bool {
        self.starting.contains_key(child) || self.serving.contains(child)
    }

    fn start(&self, poll: &Readiness) -> io::Result<Running> {
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = Command::new(&self.program);
        command.arg(WORKER);
        command.env_remove(super::super::bootstrap::OPERATOR_ENV);
        spawn::clear_activation(&mut command);
        let null = File::options().read(true).open("/dev/null")?;
        let slots = vec![
            (above_launch_slots(null.as_raw_fd())?, 0),
            (above_launch_slots(libc::STDOUT_FILENO)?, 1),
            (above_launch_slots(libc::STDERR_FILENO)?, 2),
            (above_launch_slots(theirs.as_raw_fd())?, ORDER_FD),
        ];
        let process = spawn::start(&command, &self.cwd, &slots, None, false)?;
        let watched = (|| {
            let exit = poll.watch_exit(&process)?;
            let mut orders = Conn::new(poll, ours)?;
            orders.watch()?;
            Ok::<_, io::Error>((exit, orders))
        })();
        match watched {
            Ok((exit, orders)) => Ok(Running {
                process,
                exit,
                orders,
            }),
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                Err(error)
            }
        }
    }

    /// Send one order. A failed write leaves the stream unusable, so the host
    /// is treated as lost on the launcher's next turn.
    fn order(&mut self, poll: &Readiness, order: &Order, rights: &[RawFd]) -> io::Result<()> {
        if self.running.is_none() {
            self.running = Some(self.start(poll)?);
        }
        let running = self.running.as_mut().expect("started above");
        let sent = write_message(&mut running.orders.stream, &order.encode(), rights);
        if sent.is_err() {
            running.orders.closed = true;
        }
        sent
    }

    fn order_start(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        image: &Image,
        scratch: PathBuf,
    ) -> io::Result<()> {
        let Mode::Serving(_, serve) = &launch.mode else {
            unreachable!("a packed start is a serving launch")
        };
        let packed = image.packed.as_ref().expect("a packed image");
        std::fs::create_dir_all(&scratch)?;
        let (ours, theirs) = UnixStream::pair()?;
        let (front, place) = UnixStream::pair()?;
        // A Hub's `places` stream follows its lifecycle and Front streams.
        let (mut places, mut hub) = (None, None);
        if let Some(params) = &image.services.places {
            let (ours, theirs) = UnixStream::pair()?;
            places = Some((Conn::new(poll, ours)?, params.clone()));
            hub = Some(theirs);
        }
        let rights: Vec<RawFd> = [&theirs, &place]
            .into_iter()
            .chain(&hub)
            .map(AsRawFd::as_raw_fd)
            .collect();
        let prepared = PreparedChild {
            opening: Some(ServingOpen {
                version: (serve.activation != 0).then_some(serve.activation),
                store: serve.store_id,
                n_place: image.n_place,
            }),
            selection: Some(Selection::new(serve.activation, launch.assembly.clone())),
            endpoint: Some(Conn::new(poll, ours)?),
            front: Some(front),
            answer: None,
            install_target: None,
            triggers: None,
            cgroup: None,
            places,
        };
        let child = launch.child();
        let order = Order::Start(Box::new(Start {
            launch,
            code: packed.code.clone(),
            root: packed.root,
            module: packed.module.clone(),
            digest: image.digest,
            n_place: image.n_place,
            scratch,
        }));
        self.order(poll, &order, &rights)?;
        self.starting.insert(child, prepared);
        Ok(())
    }
}

impl Drop for PackHost {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

impl ChildSupervisor {
    /// Serve packed Places in a pack host process of the executable at `program`.
    pub(in crate::launcher) fn supervise_pack_host(&mut self, program: PathBuf, cwd: PathBuf) {
        self.pack = Some(PackHost::new(program, cwd));
    }

    /// Order a serving start from the pack host when the image has a Place
    /// module and the launch needs nothing only a process has: a recording, the
    /// launcher's resolver service, or launch words its native entry parses.
    /// Any other launch is handed back for a dedicated process.
    pub(super) fn start_packed(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        image: Image,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) -> Option<(Launch, Image)> {
        let packs = matches!(launch.mode, Mode::Serving(..))
            && launch.recording.is_none()
            && image.packed.is_some()
            && !image.services.resolver.needed()
            && !launch
                .args
                .first()
                .is_some_and(|w| w.starts_with("--hirsel-"));
        let scratch = self.scratch_of(&launch.group);
        let Some(pack) = self.pack.as_mut().filter(|_| packs) else {
            return Some((launch, image));
        };
        let child = launch.child();
        match pack.order_start(poll, launch, &image, scratch) {
            Ok(()) => {
                if let Some(signal) = pending_signal {
                    self.signal_packed(&child, signal);
                }
            }
            Err(error) => {
                self.fail_active_start(&child, Refusal::Spawn(error.to_string()), notices);
            }
        }
        None
    }

    /// Stop asks the Place to drain; Kill requests a run stop on its Execution.
    pub(super) fn signal_packed(&mut self, child: &Child, signal: i32) -> bool {
        let Some(pack) = self.pack.as_mut().filter(|pack| pack.holds(child)) else {
            return false;
        };
        let order = if signal == libc::SIGKILL {
            Order::Kill(child.clone())
        } else {
            Order::Stop(child.clone())
        };
        if let Some(running) = &mut pack.running {
            let sent = write_message(&mut running.orders.stream, &order.encode(), &[]);
            running.orders.closed |= sent.is_err();
        }
        true
    }

    /// Whether the pack host serves `child`, so that it stages and publishes
    /// the child's replacements.
    pub(in crate::launcher) fn serves_packed(&self, child: &Child) -> bool {
        self.pack
            .as_ref()
            .is_some_and(|pack| pack.serving.contains(child))
    }

    /// Order the step `command` names from the pack host: for Stage, the
    /// registration of `image` on the child's Execution; for Published, its
    /// publication. The command reaches the child when the host reports the step.
    pub(in crate::launcher) fn relay_packed(
        &mut self,
        child: &Child,
        command: &HostCommand,
        image: Option<&Image>,
    ) -> Result<(), String> {
        let order = match image {
            Some(image) => {
                let packed = image
                    .packed
                    .as_ref()
                    .ok_or("the staged release serves in a dedicated process")?;
                Order::Stage(Box::new(Stage {
                    child: child.clone(),
                    code: packed.code.clone(),
                    root: packed.root,
                    module: packed.module.clone(),
                    n_place: image.n_place,
                }))
            }
            None => Order::Publish(child.clone()),
        };
        let pack = self.pack.as_mut().expect("a packed child has a pack host");
        let running = pack.running.as_mut().ok_or("the pack host was lost")?;
        if let Err(error) = write_message(&mut running.orders.stream, &order.encode(), &[]) {
            running.orders.closed = true;
            return Err(format!("the pack host was lost: {error}"));
        }
        pack.relays.push_back((child.clone(), command.clone()));
        Ok(())
    }

    /// One launcher turn of the pack host: its answers to start orders, the
    /// ends of the Places it serves, and its own loss.
    pub(super) fn turn_pack_host(
        &mut self,
        events: &[ReadyEvent],
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(pack) = &mut self.pack else {
            return Ok(());
        };
        let Some(running) = &mut pack.running else {
            return Ok(());
        };
        running.orders.fill();
        let mut told = Vec::new();
        while let Some(frame) = running.orders.frame() {
            match Notice::decode(&frame) {
                Ok(notice) => told.push(notice),
                Err(_) => running.orders.closed = true,
            }
        }
        let lost = running.orders.closed || running.exit.fired(events);
        if lost {
            let running = pack.running.take().expect("checked above");
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
            eprintln!("hirsel launcher: the pack host was lost");
        } else {
            running.orders.watch()?;
        }
        for notice in told {
            let pack = self.pack.as_mut().expect("checked above");
            match notice {
                Notice::Started(child) => {
                    if let Some(prepared) = pack.starting.remove(&child) {
                        pack.serving.insert(child.clone());
                        let mut exits = Vec::new();
                        self.promote_started(
                            child, None, prepared, None, false, &mut exits, notices,
                        )?;
                    }
                }
                Notice::Refused(child, why) => {
                    if pack.starting.remove(&child).is_some() {
                        self.fail_active_start(&child, Refusal::Spawn(why), notices);
                    }
                }
                Notice::Ended(child, status) => {
                    pack.relays.retain(|(asked, _)| asked != &child);
                    if pack.serving.remove(&child) {
                        self.ended(&child, status, notices)?;
                    }
                }
                Notice::Staged(child) | Notice::Published(child) => {
                    let asked = pack.relays.iter().position(|(asked, _)| asked == &child);
                    let Some((_, command)) = asked.and_then(|at| pack.relays.remove(at)) else {
                        continue;
                    };
                    if !self.send_command(&child, &command) {
                        let gone = HostReply::Refused("the child has no live endpoint".into());
                        notices.push(ChildNotice::Reply(child, gone));
                    }
                }
                Notice::Unstaged(child, why) => {
                    let asked = pack.relays.iter().position(|(asked, _)| asked == &child);
                    if asked.and_then(|at| pack.relays.remove(at)).is_some() {
                        notices.push(ChildNotice::Reply(child, HostReply::Refused(why)));
                    }
                }
            }
        }
        if lost {
            let pack = self.pack.as_mut().expect("checked above");
            let starting: Vec<_> = pack.starting.drain().map(|(child, _)| child).collect();
            let serving: Vec<_> = pack.serving.drain().collect();
            pack.relays.clear();
            for child in starting {
                let why = Refusal::Spawn("the pack host was lost".into());
                self.fail_active_start(&child, why, notices);
            }
            for child in serving {
                self.ended(&child, Status::Signal(libc::SIGKILL), notices)?;
            }
        }
        Ok(())
    }
}
