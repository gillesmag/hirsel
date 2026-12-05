//! NET-20: where a run keeps its shared receives. The socket provider owns
//! their state; the scheduler asks it whether a note is still to come and
//! has it publish the notes that are ready.
#[cfg(feature = "record")]
use crate::recording::group::Group;

/// A run's shared receives, as the scheduler reaches them.
pub trait SharedReceives {
    /// Whether a note is still to come from outside the run.
    fn waits(&self) -> bool;

    /// Whether `publish` would publish a note now, with nothing more from
    /// outside the run: a task queued a member itself, as a credit raise does.
    /// # Safety
    /// No task runs; the run pins its files and each receive's channel.
    unsafe fn due(&self) -> bool;

    /// Publish the note of every shared receive that has something to take.
    /// True when a note was published.
    /// # Safety
    /// No task runs; the run pins its files and each receive's channel.
    unsafe fn publish(&mut self, #[cfg(feature = "record")] group: Option<Group>) -> bool;
}

/// A run's shared receives: none until its first one is opened. Only the
/// socket provider fills it, so it knows the value's type.
#[derive(Default)]
pub struct Slot(pub Option<Box<dyn SharedReceives>>);

impl Slot {
    pub fn waits(&self) -> bool {
        self.0.as_ref().is_some_and(|receives| receives.waits())
    }

    /// # Safety
    /// As `SharedReceives::due`.
    pub unsafe fn due(&self) -> bool {
        // SAFETY: by the contract.
        self.0
            .as_ref()
            .is_some_and(|receives| unsafe { receives.due() })
    }

    /// # Safety
    /// As `SharedReceives::publish`.
    pub unsafe fn publish(&mut self, #[cfg(feature = "record")] group: Option<Group>) -> bool {
        match &mut self.0 {
            // SAFETY: by the contract.
            Some(receives) => unsafe {
                receives.publish(
                    #[cfg(feature = "record")]
                    group,
                )
            },
            None => false,
        }
    }
}
