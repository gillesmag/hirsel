//! Descriptor slots and rights for a dedicated streamed Store launch.
use super::{Application, Destination, OwnedFd, above_launch_slots, io};
use hirsel_core_net::secret_rights::SecretRight;
use std::os::fd::AsRawFd;

pub(super) const APPLICATION_JOURNAL: [Application; 3] = [
    Application::JournalData,
    Application::JournalControl,
    Application::JournalObject,
];

/// Hand a seated child its journal slot (data, control, object link) at `targets` and the
/// seat rights that name each descriptor, so its seat opens streamed.
pub(super) fn push_journal<D: Destination>(
    slot: &crate::launcher::journal::SlotStreams,
    targets: [D; 3],
    workspace_ceiling: u64,
    slots: &mut Vec<(OwnedFd, D)>,
    rights: &mut Vec<hirsel_core_net::secret_rights::SecretRight>,
) -> io::Result<()> {
    use hirsel_core_net::secret_rights::{
        FLEET_SEAT, SEAT_JOURNAL_CONTROL, SEAT_JOURNAL_DATA, SEAT_JOURNAL_OBJECT,
        SEAT_WORKSPACE_CEILING, label,
    };
    rights.push(SecretRight {
        label: label(FLEET_SEAT, SEAT_WORKSPACE_CEILING),
        policy: "text".into(),
        material: workspace_ceiling.to_string().into_bytes().into(),
    });
    let [data, control, object] = targets;
    for (fd, target, field) in [
        (slot.data.as_raw_fd(), data, SEAT_JOURNAL_DATA),
        (slot.control.as_raw_fd(), control, SEAT_JOURNAL_CONTROL),
        (slot.object.as_raw_fd(), object, SEAT_JOURNAL_OBJECT),
    ] {
        slots.push((above_launch_slots(fd)?, target));
        rights.push(SecretRight {
            label: label(FLEET_SEAT, field),
            policy: "fd".into(),
            material: target.number().to_string().into_bytes().into(),
        });
    }
    Ok(())
}
