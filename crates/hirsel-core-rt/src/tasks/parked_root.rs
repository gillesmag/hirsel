//! Only a live provider, transferred input, pending send, or code pin
//! retains the corresponding owner between root turns.
use super::*;
use hirsel_rt_kernel::tasks::running::RunningTask;

pub(super) struct ParkedRoot {
    frame: Option<frame::FrameHomes>,
    body: Body,
    code: u64,
    consumed: bool,
    state: State,
    polls_left: u32,
    arc_runtime: bool,
    arc_hooks: bool,
    #[cfg(feature = "record")]
    replay: bool,
    #[cfg(feature = "record")]
    latest_pair: bool,
    #[cfg(feature = "record")]
    group: Option<Group>,
    #[cfg(feature = "record")]
    channel_tape: ChannelTape,
    extensions: Option<Box<Extensions>>,
}

#[derive(Default)]
pub(super) struct Extensions {
    operation: *mut Operation,
    pending_frame: Option<FrameRecord>,
    input: Option<(ZeroBlock, Option<Body>)>,
    // Code remains pinned through retirement of the frame and transfer input.
    pins: Vec<(u64, hirsel_rt_kernel::code::CodePin)>,
}

impl ParkedRoot {
    pub(super) fn park(root: RootContinuation, spare: Option<Box<Extensions>>) -> Self {
        let (frame, pending_frame) = match root.frame.map(FrameRecord::into_idle_homes) {
            Some(Ok(homes)) => (Some(homes), None),
            Some(Err(frame)) => (None, Some(frame)),
            None => (None, None),
        };
        let (input, code, consumed) = match root.moved {
            Moved::Spawned => (None, 0, false),
            Moved::Consumed { code } => (None, code, true),
            Moved::Block { block, resume } => (Some((block, resume)), 0, false),
        };
        let active = !root.operation.is_null()
            || pending_frame.is_some()
            || input.is_some()
            || !root.code_pins.is_empty();
        let extensions = active.then(|| {
            let mut slot = spare.unwrap_or_default();
            *slot = Extensions {
                operation: root.operation,
                pending_frame,
                input,
                pins: root.code_pins,
            };
            slot
        });
        let running = root.running;
        debug_assert_eq!(running.id, 0);
        Self {
            frame,
            body: root.body,
            code,
            consumed,
            state: root.state,
            polls_left: running.polls_left,
            arc_runtime: running.arc_runtime,
            arc_hooks: running.arc_hooks,
            #[cfg(feature = "record")]
            replay: running.replay,
            #[cfg(feature = "record")]
            latest_pair: running.latest_pair,
            #[cfg(feature = "record")]
            group: running.group,
            #[cfg(feature = "record")]
            channel_tape: root.channel_tape,
            extensions,
        }
    }

    pub(super) fn mount(mut self) -> (RootContinuation, Option<Box<Extensions>>) {
        let live = self
            .extensions
            .as_deref_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        let moved = match live.input {
            Some((block, resume)) => Moved::Block { block, resume },
            None if self.consumed => Moved::Consumed { code: self.code },
            None => Moved::Spawned,
        };
        let running = RunningTask {
            id: 0,
            context: ptr::null_mut(),
            polls_left: self.polls_left,
            arc_hooks: self.arc_hooks,
            arc_runtime: self.arc_runtime,
            #[cfg(feature = "record")]
            group: self.group,
            #[cfg(feature = "record")]
            replay: self.replay,
            #[cfg(feature = "record")]
            latest_pair: self.latest_pair,
        };
        (
            RootContinuation {
                running,
                #[cfg(feature = "record")]
                channel_tape: self.channel_tape,
                state: self.state,
                operation: live.operation,
                frame: live
                    .pending_frame
                    .or_else(|| self.frame.map(FrameRecord::from_idle_homes)),
                body: self.body,
                moved,
                code_pins: live.pins,
            },
            self.extensions,
        )
    }
}
