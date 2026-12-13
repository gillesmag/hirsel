//! Logical `charge-v1` sizing uses logical sizes only (never native padding) so `Capacity` triggers identically across engines; `None` means overflow past `u64::MAX`.

pub const POLICY: &str = "charge-v1";

pub const TASK_RECORD: u64 = 256;
pub const CAUSE_CELL: u64 = 32;
pub const CHANNEL_BASE: u64 = 64;
pub const CONNECTION_BASE: u64 = 64;
pub const CONNECTION_MAX_CAPACITY: u64 = (1 << 22) - 1;
pub const CONNECTION_MAX_ROOM: u64 = (1 << 40) - 1;
pub const LATEST_ROOT: u64 = 32;
pub const POSTED_ROOT: u64 = 64;
pub const CORES_HANDLE: u64 = 64;
pub const SHARED_NODE: u64 = 40;
pub const PROVIDE_CELL: u64 = 32;
pub const EXEC_HANDLE: u64 = 8;
pub const MAP_ENTRY_EXTRA: u64 = 16;
pub const FLOW_PORT_BASE: u64 = 64;
pub const FLOW_SLOT_EXTRA: u64 = 16;
pub const COUNTED_EXTRA: u64 = 8;
pub const ROUND_MASK: u64 = 7;

/// Resource and region blocks are admitted separately, so holders count only the pointer.
pub fn held(repr: crate::Repr, recipe: &crate::Recipe) -> Option<u64> {
    match repr {
        crate::Repr::Resource => Some(crate::POINTER),
        crate::Repr::Region => Some(16),
        _ => recipe.logical_size,
    }
}
pub const FIRST_GROWTH: u64 = 4;

pub const fn round8(n: u64) -> Option<u64> {
    match n.checked_add(ROUND_MASK) {
        Some(m) => Some(m & !ROUND_MASK),
        None => None,
    }
}

pub const fn boxed(payload: u64) -> Option<u64> {
    round8(payload)
}

pub const fn seq(capacity: u64, elem: u64) -> Option<u64> {
    match capacity.checked_mul(elem) {
        Some(n) => round8(n),
        None => None,
    }
}

/// Largest admissible `List[T]` capacity `floor((2^64 - 8) / size)`. `None` for sizes 0 (unbounded ZST) and 1 (static byte views can exceed capacity).
pub const fn seq_len_bound(size: u64) -> Option<u64> {
    if size < 2 {
        None
    } else {
        Some((u64::MAX - 7) / size)
    }
}

pub const fn map(capacity: u64, key: u64, value: u64) -> Option<u64> {
    match key.checked_add(value) {
        Some(kv) => match kv.checked_add(MAP_ENTRY_EXTRA) {
            Some(entry) => seq(capacity, entry),
            None => None,
        },
        None => None,
    }
}

pub const fn counted(payload: u64) -> Option<u64> {
    match payload.checked_add(COUNTED_EXTRA) {
        Some(n) => round8(n),
        None => None,
    }
}

pub const fn shared(payload: u64) -> Option<u64> {
    match payload.checked_add(SHARED_NODE) {
        Some(n) => round8(n),
        None => None,
    }
}

pub const fn closure_env(captures: u64) -> Option<u64> {
    round8(captures)
}

pub const fn resource(storage: u64, grant: u64) -> Option<u64> {
    match storage.checked_add(CAUSE_CELL) {
        Some(n) => n.checked_add(grant),
        None => None,
    }
}

pub const fn task(result: u64, n: u64) -> Option<u64> {
    match (TASK_RECORD + CAUSE_CELL).checked_add(result) {
        Some(r) => r.checked_add(n),
        None => None,
    }
}

pub const fn standalone(payload: u64) -> Option<u64> {
    match payload.checked_add(8) {
        Some(n) => round8(n),
        None => None,
    }
}

pub const fn span_builder(capacity: u64, elem: u64) -> Option<u64> {
    match capacity.checked_mul(elem) {
        Some(n) => match n.checked_add(8) {
            Some(m) => round8(m),
            None => None,
        },
        None => None,
    }
}

pub const fn seq_index(count: u64) -> Option<u64> {
    match count.checked_mul(8) {
        Some(n) => match n.checked_add(24) {
            Some(m) => round8(m),
            None => None,
        },
        None => None,
    }
}

pub const fn region(bytes: u64) -> Option<u64> {
    round8(bytes)
}

pub const fn region_text(len: u64) -> Option<(u64, u64)> {
    if len > u64::MAX - 24 - ROUND_MASK {
        return None;
    }
    Some((24 + len, (8 + len + ROUND_MASK) & !ROUND_MASK))
}

pub const fn channel(capacity: u64, item: u64) -> Option<u64> {
    match capacity.checked_mul(item) {
        Some(n) => n.checked_add(CHANNEL_BASE),
        None => None,
    }
}

pub fn port(capacity: u64, item: u64) -> Option<u64> {
    item.checked_add(FLOW_SLOT_EXTRA)?
        .checked_mul(capacity)?
        .checked_add(FLOW_PORT_BASE)
}

pub const fn grown_capacity(current: u64, needed: u64) -> Option<u64> {
    let doubled = match current.checked_mul(2) {
        Some(d) => d,
        None => return None,
    };
    let c = if doubled < FIRST_GROWTH {
        FIRST_GROWTH
    } else {
        doubled
    };
    Some(if c < needed { needed } else { c })
}
