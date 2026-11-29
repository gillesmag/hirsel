use super::{ChildSupervisor, Image, Mode, Refusal};
use crate::launcher::{
    Images,
    lifecycle::ObjectLifecycle,
    session::{HostReply, InstallKind, Launch, Phase},
};
use hirsel_core_ids::ContentHash;

pub(in crate::launcher) enum StartCheck {
    Existing(Phase, Option<HostReply>),
    Pending,
    Refused(Refusal),
    Ready(Image),
}

impl ChildSupervisor {
    pub(in crate::launcher) fn check_start(
        &self,
        launch: &Launch,
        objects: &mut ObjectLifecycle<impl Images>,
    ) -> StartCheck {
        let child = launch.child();
        if let Some(kept) = self.children.get(&child) {
            return StartCheck::Existing(kept.state.phase.clone(), kept.install_reply.clone());
        }
        if self.pending.contains_key(&child) || self.queued_signals.contains_key(&child) {
            return StartCheck::Pending;
        }
        let refusal = match self.listeners.get(&launch.group) {
            None => Some(Refusal::UnknownGroup),
            Some(listener) if listener.retiring => Some(Refusal::Retiring),
            Some(_) if launch.assembly.len() != 32 => Some(Refusal::Mismatch),
            Some(_)
                if launch.recording.as_ref().is_some_and(|r| {
                    r.id.len() != 16 || !matches!(launch.mode, Mode::Serving(..))
                }) =>
            {
                Some(Refusal::Mismatch)
            }
            Some(_) if matches!(launch.mode, Mode::Install(_, InstallKind::Standalone(0), _)) => {
                Some(Refusal::Mismatch)
            }
            Some(_) => None,
        };
        if let Some(why) = refusal {
            return StartCheck::Refused(why);
        }
        match objects.claim_image(launch) {
            Some(Ok(image))
                if image.recording
                    && matches!(launch.mode, Mode::Serving(..))
                    && launch.recording.is_none() =>
            {
                objects.release_claim(&child);
                let assembly = ContentHash(launch.assembly.as_slice().try_into().unwrap());
                StartCheck::Refused(Refusal::Image(format!(
                    "assembly {assembly}: a recording image serves only while recording"
                )))
            }
            None => StartCheck::Refused(Refusal::Held),
            Some(Err(why)) => StartCheck::Refused(Refusal::Image(why)),
            Some(Ok(image)) => StartCheck::Ready(image),
        }
    }
}
