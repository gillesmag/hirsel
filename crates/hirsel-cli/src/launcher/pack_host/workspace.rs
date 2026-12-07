//! A packed streamed seat's workspace (docs/spec/packing.md "Packed Places"): the pack
//! host keeps `host.places.workspace.bytes` unspent for its Places' phases and lends a
//! Place's Unit root phase room past the root limit its launch plan admitted, never past
//! the class line's `memory_bytes`. `host.places.workspace.reserve` of it serves only the
//! closes of Places the pack host is stopping, and a Place that holds a lend longer than
//! `host.places.workspace.hold_ms` is stopped.
use super::super::session::Launch;
use hirsel_rt_host::secret::rights::Workspace;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The pack host's workspace settings, as the launcher passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceSettings {
    pub(crate) bytes: u64,
    pub(crate) reserve: u64,
    pub(crate) hold_ms: u64,
}

impl WorkspaceSettings {
    /// The settings of a host file that states none of `host.places.workspace`.
    pub(crate) const DEFAULT: Self = Self {
        bytes: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_BYTES,
        reserve: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_RESERVE,
        hold_ms: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_HOLD_MS,
    };

    /// The pack host's arguments for these settings.
    pub(crate) fn arguments(self) -> [String; 3] {
        [self.bytes, self.reserve, self.hold_ms].map(|n| n.to_string())
    }

    /// Settings from the pack host's arguments; the reserve lies inside the pool.
    pub fn parse(args: &[std::ffi::OsString]) -> Option<Self> {
        let [bytes, reserve, hold_ms] = args else {
            return None;
        };
        let number = |arg: &std::ffi::OsString| arg.to_str()?.parse::<u64>().ok();
        let settings = Self {
            bytes: number(bytes)?,
            reserve: number(reserve)?,
            hold_ms: number(hold_ms)?,
        };
        (settings.reserve < settings.bytes && settings.hold_ms > 0).then_some(settings)
    }
}

/// The bytes the pack host keeps unspent for its Places' phases.
pub(in crate::launcher) struct WorkspacePool {
    bytes: u64,
    reserve: u64,
    lent: Mutex<u64>,
}

impl WorkspacePool {
    pub(in crate::launcher) fn new(settings: WorkspaceSettings) -> Arc<Self> {
        Arc::new(Self {
            bytes: settings.bytes,
            reserve: settings.reserve,
            lent: Mutex::new(0),
        })
    }

    /// The largest phase need any Place on this pack host can ever be lent: the pool less
    /// its stopping-close reserve.
    pub(in crate::launcher) fn usable(&self) -> u64 {
        self.bytes.saturating_sub(self.reserve)
    }

    /// Take `bytes`, out of the reserve too only for a close the pack host started.
    /// No request above `usable()` (`W - reserve`) is ever admitted, even from the reserve.
    /// A refusal names the bytes still available to the asker.
    fn take(&self, bytes: u64, closing: bool) -> Result<(), u64> {
        let mut lent = self.lent.lock().unwrap_or_else(|e| e.into_inner());
        let usable = self.usable();
        let kept = if closing { 0 } else { self.reserve };
        let available = self.bytes.saturating_sub(kept).saturating_sub(*lent);
        if bytes > usable {
            return Err(usable.min(available));
        }
        if bytes > available {
            return Err(available);
        }
        *lent += bytes;
        Ok(())
    }

    fn put(&self, bytes: u64) {
        let mut lent = self.lent.lock().unwrap_or_else(|e| e.into_inner());
        *lent = lent.saturating_sub(bytes);
    }
}

/// What one Place holds of the pool, as the pack host's board sees it.
pub(in crate::launcher) struct Hold {
    state: Mutex<HoldState>,
}

#[derive(Default)]
struct HoldState {
    lent: u64,
    /// When the Place last went from holding nothing to holding a lend.
    since: Option<Instant>,
    /// When the pack host began stopping the Place: its close may take the reserve.
    stopping: Option<Instant>,
    killed: bool,
}

/// What the pack host does to a Place that holds a lend too long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::launcher) enum Overdue {
    /// Stop it as the launcher would, so its close may take the reserve.
    Stop,
    /// It still holds a lend `hold` after its stop began: end it.
    Kill,
}

impl Hold {
    /// The pack host is stopping the Place: let its close take the reserve.
    pub(in crate::launcher) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopping.get_or_insert_with(Instant::now);
    }

    /// What to do at `now` to a Place that may hold a lend for `hold` at most. Each
    /// answer is given once.
    pub(in crate::launcher) fn overdue(&self, now: Instant, hold: Duration) -> Option<Overdue> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let late = |at: Instant| now.saturating_duration_since(at) > hold;
        let since = state.since?;
        match state.stopping {
            None if late(since) => {
                state.stopping = Some(now);
                Some(Overdue::Stop)
            }
            Some(stopping) if late(stopping) && late(since) && !state.killed => {
                state.killed = true;
                Some(Overdue::Kill)
            }
            _ => None,
        }
    }
}

pub(in crate::launcher) struct SeatWorkspace {
    pool: Arc<WorkspacePool>,
    /// The class line's `memory_bytes`; a group that states none has no ceiling.
    ceiling: u64,
    /// The root limit the Place's launch plan admitted.
    root_limit: u64,
    hold: Arc<Hold>,
}

impl SeatWorkspace {
    pub(in crate::launcher) fn new(
        pool: Arc<WorkspacePool>,
        launch: &Launch,
        root_limit: u64,
    ) -> Self {
        Self {
            pool,
            ceiling: launch.memory.unwrap_or(u64::MAX),
            root_limit,
            hold: Arc::new(Hold {
                state: Mutex::new(HoldState::default()),
            }),
        }
    }

    pub(in crate::launcher) fn hold(&self) -> Arc<Hold> {
        self.hold.clone()
    }
}

impl Workspace for SeatWorkspace {
    fn lend(&self, bytes: u64) -> Result<u64, u64> {
        let mut state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
        let room = self
            .ceiling
            .saturating_sub(self.root_limit.saturating_add(state.lent));
        let closing = state.stopping.is_some();
        if bytes > room {
            return Err(room);
        }
        self.pool
            .take(bytes, closing)
            .map_err(|available| available.min(room))?;
        if state.lent == 0 && bytes > 0 {
            state.since = Some(Instant::now());
        }
        state.lent += bytes;
        Ok(self.ceiling)
    }

    fn repay(&self, bytes: u64) {
        let mut state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
        // The root may give back bytes of its own limit too; only lent bytes return.
        let back = bytes.min(state.lent);
        state.lent -= back;
        self.pool.put(back);
        if state.lent == 0 {
            state.since = None;
        }
    }
}

impl Drop for SeatWorkspace {
    /// A Place's end returns what it still held.
    fn drop(&mut self) {
        let state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
        self.pool.put(state.lent);
    }
}
