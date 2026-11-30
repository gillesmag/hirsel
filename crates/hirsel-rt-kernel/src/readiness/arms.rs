//! Provider wait registrations and captured readiness for one scheduling turn.
pub const CHANNEL_TOKEN_TAG: u64 = 1 << 63;

#[derive(Clone, Copy, Eq)]
struct ReadyToken(u64);
impl PartialEq for ReadyToken {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(feature = "unit-check")]
        ROUTE_WORK.set(ROUTE_WORK.get() + 1);
        self.0 == other.0
    }
}
impl std::hash::Hash for ReadyToken {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        #[cfg(feature = "unit-check")]
        ROUTE_WORK.set(ROUTE_WORK.get() + 1);
        self.0.hash(state);
    }
}
#[cfg(feature = "unit-check")]
thread_local! {
    pub static ROUTE_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy)]
pub struct ReadyArm {
    token: u64,
    identity: u64,
}

impl ReadyArm {
    pub fn token(self) -> u64 {
        self.token
    }
}

struct Arm<T> {
    task: T,
    identity: u64,
    last_turn: u64,
}

type Registrations<T> = std::collections::HashMap<ReadyToken, Arm<T>, foldhash::fast::RandomState>;

pub struct WaitArms<T> {
    // Runtime-issued tokens become keys when a provider first parks.
    live: Option<Box<Registrations<T>>>,
    next_identity: u64,
    turn: u64,
}

impl<T> Default for WaitArms<T> {
    fn default() -> Self {
        Self {
            live: Default::default(),
            next_identity: 0,
            turn: 0,
        }
    }
}

impl<T> WaitArms<T> {
    /// Even after the last arm retires, its identity must not be reused.
    pub fn has_issued_arm(&self) -> bool {
        self.next_identity != 0
    }

    pub fn insert(&mut self, token: u64, task: T) {
        let identity = self.next_identity;
        self.next_identity = identity
            .checked_add(1)
            .unwrap_or_else(|| crate::run_stop::stop_static(b"HostHandles"));
        self.live.get_or_insert_with(Box::default).insert(
            ReadyToken(token),
            Arm {
                task,
                identity,
                last_turn: 0,
            },
        );
    }

    pub fn capture(&mut self, tokens: impl IntoIterator<Item = u64>, captured: &mut Vec<ReadyArm>) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        self.turn = self
            .turn
            .checked_add(1)
            .unwrap_or_else(|| crate::run_stop::stop_static(b"HostHandles"));
        captured.extend(tokens.into_iter().filter_map(|token| {
            let arm = live.get_mut(&ReadyToken(token))?;
            if arm.last_turn == self.turn {
                return None;
            }
            arm.last_turn = self.turn;
            Some(ReadyArm {
                token,
                identity: arm.identity,
            })
        }));
    }

    pub fn take_captured(&mut self, ready: ReadyArm) -> Option<T> {
        use std::collections::hash_map::Entry;
        match self.live.as_mut()?.entry(ReadyToken(ready.token)) {
            Entry::Occupied(arm) if arm.get().identity == ready.identity => Some(arm.remove().task),
            _ => None,
        }
    }

    pub fn providers(&self) -> impl Iterator<Item = &T> {
        self.live
            .iter()
            .flat_map(|live| live.iter())
            .filter(|(token, _)| token.0 & CHANNEL_TOKEN_TAG == 0)
            .map(|(_, arm)| &arm.task)
    }

    pub fn is_empty(&self) -> bool {
        self.live.as_ref().is_none_or(|live| live.is_empty())
    }

    /// A stack-free park releases an empty table and preserves the next arm identity.
    pub fn release_inactive(&mut self) {
        if self.is_empty() {
            self.live = None;
        }
    }

    #[cfg(feature = "unit-check")]
    pub fn len(&self) -> usize {
        self.live.as_ref().map_or(0, |live| live.len())
    }

    pub fn remove(&mut self, token: u64) {
        if let Some(live) = &mut self.live {
            live.remove(&ReadyToken(token));
        }
    }

    pub fn get(&self, token: u64) -> Option<&T> {
        self.live
            .as_ref()?
            .get(&ReadyToken(token))
            .map(|arm| &arm.task)
    }
}
