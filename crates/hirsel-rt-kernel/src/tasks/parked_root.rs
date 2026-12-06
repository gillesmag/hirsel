//! Only a live provider, transferred input, pending send, or code pin
//! retains the corresponding owner between root turns.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use crate::tasks::running::RunningTask;

pub(super) struct ParkedRoot {
    frame: Option<frame::FrameHomes>,
    pub(super) resume: Resume,
    state: State,
    // The scheduler resets this to POLLS_PER_TURN (64).
    polls_left: u8,
    // Only a helper root holds this, from its ABI park until the next mount.
    pub(super) abi: Option<crate::context::ParkedControl>,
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
}

#[derive(Default)]
pub(super) struct Extensions {
    target: Option<ResumeTarget>,
    operation: *mut Operation,
    pending_frame: Option<FrameRecord>,
    input: Option<(ZeroBlock, Option<Body>)>,
    // Code remains pinned through retirement of the frame and transfer input.
    pins: Vec<(u64, crate::code::CodePin)>,
}

impl ParkedRoot {
    pub(super) fn park(
        root: RootContinuation,
        resume: Resume,
        layout: &impl HomeLayout,
        spare: Option<Box<Extensions>>,
    ) -> (Self, Option<Box<Extensions>>) {
        let (frame, pending_frame) = match root.frame.map(FrameRecord::into_idle_homes) {
            Some(Ok(homes)) => (Some(homes), None),
            Some(Err(frame)) => (None, Some(frame)),
            None => (None, None),
        };
        let (input, code) = match root.moved {
            Moved::Spawned => (None, None),
            Moved::Consumed { code } => (None, Some(code)),
            Moved::Block { block, resume } => (Some((block, resume)), None),
        };
        let target = ResumeTarget {
            body: root.body,
            code,
        };
        // Siblings commonly enter the same guest glue. A later transfer to
        // another entry keeps its own target until the next park.
        let target = (!layout
            .resume_target()
            .is_some_and(|shared| shared.get_or_init(|| target).matches(target)))
        .then_some(target);
        let active = target.is_some()
            || !root.operation.is_null()
            || pending_frame.is_some()
            || input.is_some()
            || !root.code_pins.is_empty();
        let extensions = active.then(|| {
            let mut slot = spare.unwrap_or_default();
            *slot = Extensions {
                target,
                operation: root.operation,
                pending_frame,
                input,
                pins: root.code_pins,
            };
            slot
        });
        let running = root.running;
        debug_assert_eq!(running.id, 0);
        let parked = Self {
            frame,
            resume,
            state: root.state,
            polls_left: {
                debug_assert!(running.polls_left <= POLLS_PER_TURN);
                running.polls_left as u8
            },
            abi: None,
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
        };
        (parked, extensions)
    }

    /// `extensions` are the ones park returned. The emptied box comes back
    /// as the spare for the next park.
    #[expect(clippy::expect_used, reason = "a parked entry has a target")]
    pub(super) fn mount(
        self,
        layout: &impl HomeLayout,
        mut extensions: Option<Box<Extensions>>,
    ) -> (RootContinuation, Option<Box<Extensions>>) {
        let live = extensions
            .as_deref_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        let target = live
            .target
            .or_else(|| layout.resume_target()?.get().copied())
            .expect("parked guest entry");
        let moved = match live.input {
            Some((block, resume)) => Moved::Block { block, resume },
            None => match target.code {
                Some(code) => Moved::Consumed { code },
                None => Moved::Spawned,
            },
        };
        let running = RunningTask {
            id: 0,
            context: ptr::null_mut(),
            polls_left: self.polls_left.into(),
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
                body: target.body,
                moved,
                code_pins: live.pins,
            },
            extensions,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siblings_resume_their_own_glue_and_transferred_code() {
        struct Layout(RootShape, std::sync::OnceLock<ResumeTarget>);
        // SAFETY: both the guest layout and the shared entry stay in place.
        unsafe impl HomeLayout for Layout {
            fn shape(&self) -> &RootShape {
                &self.0
            }
            fn resume_target(&self) -> Option<&std::sync::OnceLock<ResumeTarget>> {
                Some(&self.1)
            }
        }
        unsafe extern "C" fn a(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
            1
        }
        unsafe extern "C" fn b(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
            2
        }
        let layout = Layout(RootShape::new(0, 0, 0, 0), Default::default());
        let targets = [
            (a as Body, Some(17)),
            (a, None),
            (a, Some(29)),
            (b, Some(17)),
            (a, Some(17)),
        ];
        let parked = targets.map(|(body, code)| {
            let mut root = RootContinuation::start(body);
            root.moved = code.map_or(Moved::Spawned, |code| Moved::Consumed { code });
            ParkedRoot::park(root, Resume::Port, &layout, None)
        });
        for ((body, code), (parked, extensions)) in targets.into_iter().zip(parked).rev() {
            let (root, _) = parked.mount(&layout, extensions);
            assert!(std::ptr::fn_addr_eq(root.body, body));
            let restored = match root.moved {
                Moved::Spawned => None,
                Moved::Consumed { code } => Some(code),
                #[expect(clippy::panic, reason = "a test fails by panicking")]
                Moved::Block { .. } => panic!("remounted an unexpected transfer block"),
            };
            assert_eq!(restored, code);
        }
    }
}
