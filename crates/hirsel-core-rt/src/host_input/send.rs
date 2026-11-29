use crate::{
    host_file, tasks,
    units_lang::{ClientH, LangUnit},
};
use hirsel_rt_kernel::Context;
#[cfg(feature = "record")]
use {
    crate::tape::units::{self as tape},
    hirsel_rt_kernel::recording::units::ReplayedSend,
    std::sync::Arc,
};

pub(crate) enum SendAdmission {
    Accepted,
    Closed,
    Full,
    Bounds,
    Waiting(u32),
    #[cfg(feature = "record")]
    ReplayEnded,
}

pub(crate) struct ConnectionSend<'a> {
    pub(crate) handle: *mut ClientH,
    pub(crate) value: *const u8,
    pub(crate) rows: &'a Option<Vec<[u64; 4]>>,
    pub(crate) sockets: &'a Option<CrossingSockets>,
    pub(crate) charge: u64,
    pub(crate) wait: bool,
}

impl ConnectionSend<'_> {
    /// # Safety
    /// The sender pins its context, client, initialized item and ownership rows
    /// until admission returns. A waiting send keeps the item pinned until settlement.
    #[inline]
    pub(crate) unsafe fn admit(
        self,
        _context: *mut Context,
        task: *mut tasks::Task,
    ) -> SendAdmission {
        let client = unsafe { &(*self.handle).client };
        #[cfg(feature = "record")]
        let mut note = unsafe {
            SendNote::new(
                _context,
                self.handle,
                self.value,
                self.wait,
                self.sockets.as_ref(),
            )
        };
        #[cfg(feature = "record")]
        if self.charge <= client.0.room()
            && let Some(outcome) = unsafe { note.replayed(task) }
        {
            return match outcome {
                Some(ReplayedSend::Immediate(0)) => SendAdmission::Accepted,
                Some(ReplayedSend::Waiting(id)) => SendAdmission::Waiting(id),
                Some(ReplayedSend::Immediate(1)) if !self.wait => SendAdmission::Full,
                Some(ReplayedSend::Immediate(_)) => SendAdmission::Closed,
                None => SendAdmission::ReplayEnded,
            };
        }
        let mut source = CrossSend::new(self.value);
        source.rows = self.rows.clone();
        source.sockets = self.sockets.clone();
        let sent = unsafe {
            UnitCtx::send_cross(client, source, self.charge, self.wait, || {
                &mut (*tasks::lang_unit_for(task)).ctx
            })
        };
        match sent {
            Sent::Accepted => {
                #[cfg(feature = "record")]
                note.note(Some(0), None);
                SendAdmission::Accepted
            }
            Sent::Bounds => SendAdmission::Bounds,
            Sent::Closed(_) => {
                #[cfg(feature = "record")]
                note.note(Some(if self.wait { 1 } else { 2 }), None);
                SendAdmission::Closed
            }
            Sent::Full(_) => {
                #[cfg(feature = "record")]
                note.note(Some(1), None);
                SendAdmission::Full
            }
            Sent::Waiting(id) => {
                #[cfg(feature = "record")]
                note.note(None, Some(id));
                SendAdmission::Waiting(id)
            }
        }
    }
}

pub(crate) fn withdraw_send(unit: &mut LangUnit, client: &Client, id: u32) -> bool {
    #[cfg(feature = "record")]
    if unit.ctx.parking {
        return crate::tape::units::replay::withdraw_wins(unit.tape(), id);
    }
    unit.ctx.withdraw(client, id)
}

/// One send's `CONN_SEND` or `CONN_TRY_SEND`: the item, read before the send
/// moves it, written once its outcome is known.
#[cfg(feature = "record")]
struct SendNote {
    group: Option<hirsel_rt_kernel::recording::group::Group>,
    op: u8,
    item: Option<Result<(u64, Vec<u8>), &'static str>>,
    value: *const u8,
    client: *mut ClientH,
}

#[cfg(feature = "record")]
impl SendNote {
    /// # Safety
    /// `value` is the item, laid out as its connection's items are.
    /// `context` is the sending unit's own.
    unsafe fn new(
        context: *const hirsel_rt_kernel::Context,
        client: *mut ClientH,
        value: *const u8,
        wait: bool,
        sockets: Option<&hirsel_rt_kernel::unit::sockets::CrossingSockets>,
    ) -> Self {
        let group = hirsel_rt_kernel::tasks::running::current_group();
        // SAFETY: by the contract; the sender's handle pins the client, and
        // its context's registry resolves its own capability words.
        let item = unsafe {
            let conn = Arc::as_ptr(&(*client).client.0) as usize;
            let words = tape::item_words(conn, value, None);
            // A context without host files (a model unit) resolves none, and
            // a capability word left unresolved cuts the send.
            let files = host_file::files(context);
            let grants = if words.is_empty() || files.is_null() {
                Vec::new()
            } else {
                crate::tape::units::item_grants::resolve(context, &(*files).registry, &words)
            };
            tape::send_item(group, client as usize, conn, value, &grants, sockets)
        };
        let op = if wait {
            hirsel_tape_format::op::CONN_SEND
        } else {
            hirsel_tape_format::op::CONN_TRY_SEND
        };
        Self {
            group,
            op,
            item,
            value,
            client,
        }
    }

    /// A replaying sender's send, checked against its stream: the recorded
    /// immediate outcome or waiting id, or None inside once the replay has
    /// ended. None when the sender does not replay. An accepted send's item
    /// leaves: the clients it holds are dropped here, before its buffers are
    /// freed.
    /// # Safety
    /// `task` is the sender's task; the item is unmoved since `new`.
    unsafe fn replayed(&mut self, task: *mut tasks::Task) -> Option<Option<ReplayedSend>> {
        if !self.group.is_some_and(|group| group.replaying()) {
            return None;
        }
        let item = self.item.take()?;
        let outcome = crate::tape::units::replay::send(self.group, self.op, item);
        if outcome == Some(ReplayedSend::Immediate(0)) {
            // SAFETY: by the contract; the sender's handle pins the client.
            unsafe {
                let client = &*self.client;
                let rows = &client.client.0.rows;
                crate::units_lang::replay::departed(
                    &mut *tasks::lang_unit_for(task),
                    self.value,
                    rows,
                );
            }
        }
        Some(outcome)
    }

    /// An outcome at once as an `OP`, or a wait as an `ISSUE`.
    fn note(&mut self, outcome: Option<u64>, waiting: Option<u32>) {
        if let Some(item) = self.item.take() {
            tape::send(self.group, self.op, item, outcome, waiting);
        }
    }
}

use hirsel_rt_kernel::unit::sockets::CrossingSockets;

use hirsel_rt_kernel::unit::ledger::{
    UnitCtx,
    conn::{Client, Sent},
};

use hirsel_rt_kernel::unit::packing::CrossSend;
