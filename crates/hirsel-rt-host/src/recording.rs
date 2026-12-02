//! The recording as the host adapters see it. The tape provider above the
//! host defines each function under its exported name; `owns` and `source`
//! are the kernel's.
use crate::udp_net::SocketCharge;
use hirsel_core_net::exec::ExecRules;
use hirsel_rt_kernel::provider::Provider;
use hirsel_rt_kernel::recording::{Retirement, group::Group};
use hirsel_rt_kernel::unit::sockets::{Snapshot, VisitSnapshot};
use hirsel_tape_format::{Frame, Sent, Taken};
use std::sync::Arc;

unsafe extern "Rust" {
    /// The source rules in Record or the inert snapshot (or its
    /// intersection) in Replay.
    #[link_name = "hirsel_rt_recording_net_rules"]
    pub safe fn net_rules(provider: &Provider, handle: u64) -> u64;

    /// The Exec rules a taped Exec grant carries.
    #[link_name = "hirsel_rt_recording_exec_rules"]
    pub safe fn exec_rules(provider: &Provider, handle: u64) -> Option<Arc<ExecRules>>;

    /// A narrowed taped Exec grant.
    #[link_name = "hirsel_rt_recording_narrow_exec"]
    pub safe fn narrow_exec(
        provider: &Provider,
        parent: u64,
        inner: Option<u64>,
        rules: ExecRules,
    ) -> u64;

    /// A narrowed taped Net grant; its child ordinal is assigned in commit
    /// order.
    #[link_name = "hirsel_rt_recording_narrow_net"]
    pub safe fn narrow_net(provider: &Provider, parent: u64, rules: u64) -> (u64, Group);

    /// Whether `key` is a live typed socket of the tape.
    #[link_name = "hirsel_rt_recording_typed_socket"]
    pub safe fn typed_socket(provider: &Provider, key: u64) -> bool;

    /// The parts of a taped Unix stream that are still held.
    #[link_name = "hirsel_rt_recording_socket_parts"]
    pub safe fn socket_parts(provider: &Provider, key: u64, parts: u8);

    /// The running unit's stream and the number of its next tracked key
    /// object or registry entry charge.
    #[link_name = "hirsel_rt_recording_next_made"]
    pub safe fn next_made() -> Option<(u32, u64)>;

    /// The running unit's stream: 0 for the root or no tape.
    #[link_name = "hirsel_rt_recording_current_stream"]
    pub safe fn current_stream() -> u32;

    /// The running unit's stream and its next seal (or unwrap) ordinal.
    #[link_name = "hirsel_rt_recording_next_designation"]
    pub safe fn next_designation(unwrap: bool) -> (u32, u64);

    /// The socket carrier `key` (tape `handle`) leaves its unit. None when
    /// the tape does not hold it.
    #[link_name = "hirsel_rt_recording_depart"]
    pub safe fn depart(provider: &Provider, key: u64, handle: u64) -> Option<Box<Departed>>;

    /// A crossed socket attached as reactor key `reactor` in a unit whose
    /// taped sockets are on `provider`: its carrier there.
    #[link_name = "hirsel_rt_recording_settle"]
    pub safe fn settle(
        provider: &Provider,
        handle: u64,
        departed: Option<&Departed>,
        source: Provider,
        reactor: u64,
    ) -> Option<u64>;

    /// The scheduler published the wake of the shared receive `set`.
    #[link_name = "hirsel_rt_recording_shared_ready"]
    pub safe fn shared_ready(group: Option<Group>, set: u64);

    /// A take from the shared receive `set` got `taken` from the socket `key`.
    #[link_name = "hirsel_rt_recording_shared_taken"]
    pub safe fn shared_taken(group: Option<Group>, set: u64, key: u64, taken: Taken<'_>);

    /// The shared receive whose wake is due at this pump, with its frame.
    #[link_name = "hirsel_rt_recording_shared_ready_due"]
    pub safe fn shared_ready_due(group: Group) -> Option<(u64, Frame)>;

    /// The take of `set` due at this in-operation take point.
    #[link_name = "hirsel_rt_recording_shared_taken_due"]
    pub safe fn shared_taken_due(group: Group, set: u64) -> Option<(u64, Piece, Frame)>;

    /// A lent write half `key` of the shared receive `set` answered `sent`.
    #[link_name = "hirsel_rt_recording_shared_sent"]
    pub safe fn shared_sent(group: Option<Group>, set: u64, key: u64, sent: Sent);

    /// The answer of `set` that `wanted` accepts, due at this in-operation
    /// take point.
    #[link_name = "hirsel_rt_recording_shared_sent_due"]
    pub safe fn shared_sent_due(
        group: Group,
        set: u64,
        wanted: fn(u64, Sent) -> bool,
    ) -> Option<(u64, Sent, Frame)>;

    /// End the replay `Diverged(Take)` for a shared receive's `TAKE` that
    /// could not apply.
    #[link_name = "hirsel_rt_recording_shared_mismatch"]
    pub safe fn shared_mismatch(group: Group, frame: &Frame, why: &'static str);

    /// Register a served UDP group's pools with the unit that made `first`.
    #[link_name = "hirsel_rt_recording_register_udp_retirements"]
    pub safe fn register_udp_retirements(
        provider: Provider,
        first: u64,
        members: &[Arc<SocketCharge>],
        intake: Option<Arc<SocketCharge>>,
    );

    /// A pool of the unit whose provider made `handle`; `queue` for a group
    /// member's queue.
    #[link_name = "hirsel_rt_recording_pool_retirement"]
    pub safe fn pool_retirement(
        provider: Provider,
        handle: u64,
        intake: bool,
        queue: bool,
    ) -> Retirement;

    /// Name a served UDP group's pools in the running unit. Some on replay.
    #[link_name = "hirsel_rt_recording_served_udp_pools"]
    pub safe fn served_udp_pools(
        members: &[Arc<SocketCharge>],
        intake: Option<Arc<SocketCharge>>,
    ) -> Option<ServedPoolSet>;

    /// A replayed served UDP pool closed.
    #[link_name = "hirsel_rt_recording_close_udp_pool"]
    safe fn close_udp_pool(owner: Group, ordinal: u64);
}

/// A taped socket in transit: its key and object in the sending unit, its
/// reactor source's provider (absent when replaying), its snapshot, and the
/// object its take gave it.
pub struct Departed {
    pub key: u64,
    pub cell: usize,
    pub generation: u32,
    pub ordinal: usize,
    pub source: Option<Provider>,
    pub snapshot: Option<Snapshot>,
    pub arrival: Option<(usize, u32, usize)>,
}

// SAFETY: the source provider is run-pinned and moves as opaque data.
unsafe impl Send for Departed {}

impl Departed {
    pub fn source(&self) -> Option<Provider> {
        self.source
    }

    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn visit_snapshot(&mut self, visit: &mut VisitSnapshot<'_>) {
        if let Some(snapshot) = self.snapshot
            && let Some(arrival) = visit(self.ordinal as u64, snapshot)
        {
            self.arrival = Some(arrival);
        }
    }
}

/// What a replayed take from a shared receive got.
pub enum Piece {
    Bytes(Vec<u8>),
    Ended,
    Failed(u32),
}

/// A replayed served UDP group's pools: the unit that names them and the
/// ordinal of the first.
#[derive(Clone, Copy)]
pub struct ServedPoolSet {
    pub owner: Group,
    pub first: u64,
}

impl ServedPoolSet {
    pub fn member(self, index: usize) -> ServedPool {
        ServedPool {
            owner: self.owner,
            ordinal: self.first + index as u64,
        }
    }
}

/// One replayed served UDP pool; dropping it closes the pool.
pub struct ServedPool {
    owner: Group,
    ordinal: u64,
}

impl Drop for ServedPool {
    fn drop(&mut self) {
        close_udp_pool(self.owner, self.ordinal);
    }
}
