//! Child descriptor ABIs. Rust rejects duplicate discriminants within a role.
use std::collections::BTreeMap;
use std::io::{self, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::process::Command;

use hirsel_core_ids::launch::*;
use hirsel_core_net::{ingress, resolver};

pub(crate) trait Destination: Copy {
    fn number(self) -> RawFd;
}

macro_rules! layout {
    ($role:ident { $($name:ident = $fd:expr),* $(,)? }) => {
        #[derive(Clone, Copy)]
        #[repr(i32)]
        pub enum $role {
            Stdin = 0, Stdout = 1, Stderr = 2,
            $($name = $fd,)*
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
    JournalObject = 14, Retention = RETENTION_FD, HubBindings = HUB_BINDINGS_FD,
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
layout!(Eraser { Resolver = resolver::SLOT, Secrets = 5 });
layout!(Publisher { Resolver = resolver::SLOT, Secrets = 5, Code = FIRST_INHERITED_FD });
layout!(Telemetry { Rights = ingress::RIGHTS_FD, Control = ingress::CONTROL_FD, Secrets = 5 });

#[cfg(test)]
impl Destination for RawFd {
    fn number(self) -> RawFd {
        self
    }
}

pub(super) fn launch_files(
    command: &mut Command,
    slots: &mut Vec<(OwnedFd, Application)>,
    mode: &crate::launcher::session::Mode,
) -> io::Result<()> {
    designate_file(
        command,
        slots,
        &mode.retention_delivery(),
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
