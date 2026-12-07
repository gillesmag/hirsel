use super::*;

/// R2 of 30434's S6 (packing.md "Packed Places"): the pack host lends a streamed seat's
/// Unit root room past its admitted root limit up to, and never past, the class line's
/// `memory_bytes` that rode the Start. A refused lend takes nothing; a repay frees room.
#[test]
fn a_workspace_widen_never_passes_the_class_line_memory() {
    use hirsel_rt_host::secret::rights::Workspace;
    let memory = 64 << 20;
    let root_limit = 40 << 20;
    let Request::Start(mut start) = launch(0, Mode::Serving(1, serve(1, None))) else {
        unreachable!("launch builds a Start")
    };
    start.memory = Some(memory);
    let pool = super::super::pack_host::WorkspacePool::new(
        crate::launcher::pack_host::WorkspaceSettings {
            bytes: 1 << 30,
            reserve: 0,
            hold_ms: 60_000,
        },
    );
    let workspace = super::super::pack_host::SeatWorkspace::new(pool, &start, root_limit);
    // The class line's figure less the admitted root limit: 24 MiB of room.
    let room = memory - root_limit;
    assert_eq!(workspace.lend(room + 1), Err(room));
    assert_eq!(workspace.lend(room - 4096), Ok(memory));
    assert_eq!(workspace.lend(4097), Err(4096));
    assert_eq!(workspace.lend(4096), Ok(memory));
    assert_eq!(workspace.lend(1), Err(0));
    workspace.repay(8192);
    assert_eq!(workspace.lend(8193), Err(8192));
    assert_eq!(workspace.lend(8192), Ok(memory));
}

/// S6 of 30434 (packing.md "Packed Places"): the pack host's pool of
/// `host.places.workspace.bytes` funds every seat's phases, `reserve` of it only for the
/// closes of Places the pack host is stopping, and a Place's end returns what it held. A
/// Place that holds a lend past `hold_ms` is stopped, then ended if it still holds one
/// `hold_ms` later. Oracle: the settings' figures.
#[test]
fn the_workspace_pool_funds_phases_and_keeps_its_reserve_for_stopping_closes() {
    use super::super::pack_host::{SeatWorkspace, WorkspacePool};
    use hirsel_rt_host::secret::rights::Workspace;
    use std::time::{Duration, Instant};
    let mib = 1 << 20;
    let pool = WorkspacePool::new(crate::launcher::pack_host::WorkspaceSettings {
        bytes: 16 * mib,
        reserve: 4 * mib,
        hold_ms: 1_000,
    });
    let Request::Start(start) = launch(0, Mode::Serving(1, serve(1, None))) else {
        unreachable!("launch builds a Start")
    };
    let (a, b) = (
        SeatWorkspace::new(pool.clone(), &start, 0),
        SeatWorkspace::new(pool.clone(), &start, 0),
    );
    // Twelve of the sixteen MiB serve phases; the last four wait for a stopping close.
    assert_eq!(a.lend(12 * mib), Ok(u64::MAX));
    assert_eq!(b.lend(1), Err(0), "a claim on an empty pool takes nothing");
    b.hold().close();
    assert_eq!(b.lend(4 * mib + 1), Err(4 * mib));
    assert_eq!(b.lend(4 * mib), Ok(u64::MAX));
    // A Place's end gives back what it held.
    drop(b);
    let c = SeatWorkspace::new(pool.clone(), &start, 0);
    assert_eq!(
        c.lend(1),
        Err(0),
        "the reserve stays kept from a Place not stopping"
    );
    a.repay(12 * mib);
    assert_eq!(c.lend(12 * mib), Ok(u64::MAX));
    assert_eq!(c.lend(1), Err(0));

    // `c` has held a lend since just now; `hold_ms` is one second.
    let hold = Duration::from_secs(1);
    let now = Instant::now();
    assert_eq!(c.hold().overdue(now, hold), None);
    let late = now + hold + Duration::from_millis(1);
    assert_eq!(
        c.hold().overdue(late, hold),
        Some(super::super::pack_host::Overdue::Stop)
    );
    assert_eq!(
        c.hold().overdue(late, hold),
        None,
        "a Place is stopped once"
    );
    let later = late + hold + Duration::from_millis(1);
    assert_eq!(
        c.hold().overdue(later, hold),
        Some(super::super::pack_host::Overdue::Kill)
    );
    assert_eq!(c.hold().overdue(later, hold), None);
    // A Place that gave everything back holds nothing to stop it for.
    let idle = SeatWorkspace::new(pool, &start, 0);
    assert_eq!(idle.hold().overdue(later + hold * 10, hold), None);
}
