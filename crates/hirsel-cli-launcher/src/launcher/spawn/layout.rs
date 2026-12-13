use std::collections::BTreeMap;
use std::io::{self, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::process::Command;

use hirsel_core_ids::launch::*;
use hirsel_core_net::{ingress, resolver};

pub(crate) trait Destination: Copy {
    fn number(self) -> RawFd;
}

macro_rules! layout {
    ($role:ident { $($(#[$attr:meta])* $name:ident = $fd:expr),* $(,)? }) => {
        #[derive(Clone, Copy)]
        #[repr(i32)]
        pub enum $role {
            Stdin = 0, Stdout = 1, Stderr = 2,
            $($(#[$attr])* $name = $fd,)*
        }

        impl Destination for $role {
            fn number(self) -> RawFd { self as RawFd }
        }
    };
}

layout!(Stdio {});
layout!(Application {
    Rights = 3, Control = resolver::SLOT, Telemetry = TELEMETRY_SINK_FD,
    Image = 6, Front = FRONT_SESSION_FD, Places = FIRST_INHERITED_FD,
    EdgeRights = FIRST_INHERITED_FD + 1, JournalData = 10, JournalControl = 11, Assets = 12, Store = 13,
    Handover = HANDOVER_FD,
    JournalObject = 14, Retention = RETENTION_FD, HubBindings = HUB_BINDINGS_FD,
    #[cfg(hirsel_fault_laws)] FaultInstaller = hirsel_test_platform::fault::INSTALL_FD,
});
layout!(Ingress {
    Rights = ingress::RIGHTS_FD, Control = ingress::CONTROL_FD,
    Https = ingress::EDGE_HTTPS_FD, Http = ingress::EDGE_HTTP_FD, Quic = ingress::EDGE_QUIC_FD,
    Secrets = FIRST_INHERITED_FD, Telemetry = INGRESS_TELEMETRY_SINK_FD,
});
layout!(StoreControl {
    Rights = 3,
    Resolver = resolver::SLOT,
    Store = FIRST_INHERITED_FD,
    Scratch = FIRST_INHERITED_FD + 1,
    JournalData = 10,
    JournalControl = 11,
    JournalObject = 14,
});
layout!(Dev { Listener = 3, Control = resolver::SLOT, Store = 5, Front = FRONT_SESSION_FD,
    Places = FIRST_INHERITED_FD, Telemetry = INGRESS_TELEMETRY_SINK_FD });
layout!(Catalog { Operator = crate::launcher::bootstrap::OPERATOR_FD, Telemetry = TELEMETRY_SINK_FD });
layout!(Pack { Orders = crate::launcher::pack_host::ORDER_FD, Telemetry = TELEMETRY_SINK_FD });
layout!(PackedPrepare { Control = resolver::SLOT, Places = FIRST_INHERITED_FD, Entries = FIRST_INHERITED_FD + 1 });
layout!(Link { Udp = ingress::FLEET_UDP_FD });
layout!(Controller { Resolver = resolver::SLOT, Secrets = FIRST_INHERITED_FD });
layout!(Journal { Rights = ingress::RIGHTS_FD, Resolver = resolver::SLOT, Secrets = 5, Control = ingress::JOURNAL_CONTROL_FD });
layout!(DirectoryFounder { Capture = FIRST_INHERITED_FD, Target = FIRST_INHERITED_FD + 1, Lease = FIRST_INHERITED_FD + 2 });
layout!(ForkReader {
    Secrets = 5, Lease = FIRST_INHERITED_FD, Place = FIRST_INHERITED_FD + 1, Code = FIRST_INHERITED_FD + 2,
});
layout!(BucketFounder {
    Secrets = 5, Scratch = FIRST_INHERITED_FD, Lease = FIRST_INHERITED_FD + 1, Place = FIRST_INHERITED_FD + 2,
    Code = FIRST_INHERITED_FD + 3,
});
layout!(Eraser { Resolver = resolver::SLOT, Secrets = 5 });
layout!(Publisher { Resolver = resolver::SLOT, Secrets = 5, Code = FIRST_INHERITED_FD });
layout!(Telemetry { Rights = ingress::RIGHTS_FD, Control = ingress::CONTROL_FD, Secrets = 5 });

pub(super) fn install_fields(
    command: &mut Command,
    kind: &crate::launcher::session::InstallKind,
) -> u64 {
    use crate::launcher::session::InstallKind;
    match kind {
        InstallKind::Genesis => 0,
        InstallKind::Standalone(activation) => *activation,
        InstallKind::Class {
            activation,
            store: (hi, lo),
            binding,
            ..
        } => {
            command.arg(format!("--hirsel-store-id={hi:016x}{lo:016x}"));
            command.arg(format!(
                "--hirsel-install-predecessor={}",
                hirsel_core_ids::hex::encode(binding)
            ));
            *activation
        }
    }
}

#[cfg(hirsel_fault_laws)]
pub(super) fn fault_install(
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, Application)>,
    launch: &crate::launcher::session::Launch,
    image: [u8; 32],
    answer: &std::fs::File,
) -> io::Result<()> {
    use crate::launcher::session::{InstallKind, Mode};
    use hirsel_test_platform::fault::{INSTALL_FLAG, InstallScope};

    if let Mode::Install(attempt, InstallKind::Class { store, .. }, _) = &launch.mode
        && let Some(subject) = crate::fault::installer(
            InstallScope {
                image,
                store: *store,
                attempt: *attempt,
            },
            answer,
        )?
    {
        command.arg(format!("{INSTALL_FLAG}{attempt}"));
        slots.push((
            crate::launcher::above_launch_slots(subject.as_raw_fd())?,
            Application::FaultInstaller,
        ));
    }
    Ok(())
}

#[cfg(test)]
impl Destination for RawFd {
    fn number(self) -> RawFd {
        self
    }
}

pub(super) fn launch_files(
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, Application)>,
    launch: &crate::launcher::session::Launch,
) -> io::Result<()> {
    let mode = &launch.mode;
    designate_file(
        command,
        slots,
        &mode.retention_delivery(&launch.generation),
        Application::Retention,
        hirsel_core_ids::launch::RETENTION_ENV,
    )?;
    if let crate::launcher::session::Mode::Serving(_, serve) = mode {
        designate_file(
            command,
            slots,
            &serve.hub_bindings,
            Application::HubBindings,
            hirsel_core_ids::launch::HUB_BINDINGS_ENV,
        )?;
    }
    Ok(())
}

fn designate_file(
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, Application)>,
    delivery: &[u8],
    slot: Application,
    name: &str,
) -> io::Result<()> {
    if !delivery.is_empty() {
        let mut file = tempfile::tempfile()?;
        file.write_all(delivery)?;
        file.rewind()?;
        slots.push((crate::launcher::above_launch_slots(file.as_raw_fd())?, slot));
        command.env(name, slot.number().to_string());
    }
    Ok(())
}

pub(crate) struct FdTable {
    slots: BTreeMap<RawFd, OwnedFd>,
    image: Option<RawFd>,
}

impl FdTable {
    pub(super) fn program<D: Destination>(
        slots: impl IntoIterator<Item = (OwnedFd, D)>,
    ) -> io::Result<Self> {
        Self::new(slots, None)
    }

    pub(super) fn application(
        mut slots: Vec<(OwnedFd, Application)>,
        image: Option<&std::fs::File>,
    ) -> io::Result<Self> {
        if let Some(file) = image {
            slots.push((file.as_fd().try_clone_to_owned()?, Application::Image));
        }
        Self::new(slots, image.map(|_| Application::Image.number()))
    }

    fn new<D: Destination>(
        slots: impl IntoIterator<Item = (OwnedFd, D)>,
        image: Option<RawFd>,
    ) -> io::Result<Self> {
        let mut table = BTreeMap::new();
        for (source, slot) in slots {
            let target = slot.number();
            if target < 0 || table.insert(target, source).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid or duplicate launch descriptor {target}"),
                ));
            }
        }
        let max = table.last_key_value().map_or(2, |(&target, _)| target);
        let floor = max.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;
        for source in table.values_mut() {
            if source.as_raw_fd() < floor {
                *source = crate::launcher::duplicate_from(source.as_raw_fd(), floor)?;
            }
        }
        Ok(Self {
            slots: table,
            image,
        })
    }

    pub(crate) fn mappings(&self) -> impl Iterator<Item = (RawFd, RawFd)> + '_ {
        self.slots
            .iter()
            .map(|(&target, source)| (source.as_raw_fd(), target))
    }

    pub fn image(&self) -> Option<RawFd> {
        self.image.map(|target| self.slots[&target].as_raw_fd())
    }
}

pub(super) fn handover(
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, Application)>,
    launch: &crate::launcher::session::Launch,
    service: Option<(u16, u16, bool)>,
    claimant: bool,
) -> io::Result<Option<crate::launcher::handover::Endpoint>> {
    let host_pid = std::process::id();
    command.env_remove(hirsel_core_ids::launch::HANDOVER_ENV);
    let handover = if let Some((_, _, foreign)) = service
        && crate::launcher::handover::allowed(launch)
    {
        let wire = hirsel_core_net::handover_wire::Channel::new(front_session_pair(
            slots,
            Application::Handover,
        )?)?;
        let mode = if claimant { "claim" } else { "cold" };
        command.env(
            hirsel_core_ids::launch::HANDOVER_ENV,
            format!("{host_pid}:{}:{mode}", hirsel_core_ids::launch::HANDOVER_FD),
        );
        Some(crate::launcher::handover::Endpoint {
            wire,
            foreign,
            claimant,
            hello: false,
        })
    } else {
        None
    };
    Ok(handover)
}

pub(in crate::launcher) fn front_session_pair<D: Destination>(
    slots: &mut Vec<(OwnedFd, D)>,
    slot: D,
) -> io::Result<UnixStream> {
    let (front, place) = UnixStream::pair()?;
    slots.push((
        crate::launcher::above_launch_slots(place.as_raw_fd())?,
        slot,
    ));
    Ok(front)
}

pub(in crate::launcher) fn move_envelope(command: &mut Command, envelope: &[u8]) {
    if !envelope.is_empty() {
        command.arg(format!(
            "--hirsel-move-envelope={}",
            hirsel_core_ids::hex::encode(envelope)
        ));
    }
}
