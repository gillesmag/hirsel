use super::super::session::Launch;
use hirsel_rt_host::secret::rights::Workspace;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceSettings {
    pub bytes: u64,
    pub reserve: u64,
    pub(crate) hold_ms: u64,
}

impl WorkspaceSettings {
    pub(crate) const DEFAULT: Self = Self {
        bytes: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_BYTES,
        reserve: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_RESERVE,
        hold_ms: hirsel_config_schema::host_v1::DEFAULT_PLACE_WORKSPACE_HOLD_MS,
    };

    pub fn arguments(self) -> [String; 3] {
        [self.bytes, self.reserve, self.hold_ms].map(|n| n.to_string())
    }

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

    pub(in crate::launcher) fn usable(&self) -> u64 {
        self.bytes.saturating_sub(self.reserve)
    }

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

pub(in crate::launcher) struct Hold {
    state: Mutex<HoldState>,
}

#[derive(Default)]
struct HoldState {
    lent: u64,
    since: Option<Instant>,
    stopping: Option<Instant>,
    killed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::launcher) enum Overdue {
    Stop,
    Kill,
}

impl Hold {
    pub(in crate::launcher) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopping.get_or_insert_with(Instant::now);
    }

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
    ceiling: u64,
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
        let back = bytes.min(state.lent);
        state.lent -= back;
        self.pool.put(back);
        if state.lent == 0 {
            state.since = None;
        }
    }
}

impl Drop for SeatWorkspace {
    fn drop(&mut self) {
        let state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
        self.pool.put(state.lent);
    }
}
