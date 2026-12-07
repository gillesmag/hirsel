//! FORM #91: late source binding for the existing Cause.site word at offset24.
//! A linked site is its file's first site word plus a byte offset or an annex
//! position ordinal. Failure reporting borrows the tables supplied by the driver.
use crate::entry::OsProcess;
use hirsel_core_layout::source_positions;
use hirsel_rt_kernel::cause::Cause;

#[unsafe(export_name = "hirsel_core_logical_source_table_v1")]
pub static LOGICAL_SOURCE_TABLE_V1: u8 = source_positions::TAG;

#[unsafe(export_name = "hirsel_core_linked_source_table_v1")]
pub static LINKED_SOURCE_TABLE_V1: u8 = source_positions::TAG;

use hirsel_rt_kernel::abi_sites::{SourceFile, SourceTable, SourceView};

// The offset is relative to the entire file directory's byte allocation.
unsafe fn bytes(view: &SourceView, files: *const SourceFile) -> &[u8] {
    // SAFETY: the source binder put this range inside the file allocation.
    unsafe { std::slice::from_raw_parts(files.cast::<u8>().add(view.offset), view.len) }
}

/// Bind current source storage before running an explicitly constructed process.
/// Null removes the binding. No table storage is copied, read or freed.
/// # Safety
/// The process is exclusively borrowed before run. A nonnull table, its arrays
/// and file bytes remain immutable and pinned through reporting. Each relative
/// range is within the allocation starting at `files`. Every nonzero
/// cause site designates a bound ordinal or a UTF-8 boundary in a linked file.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_process_set_sources(
    process: *mut OsProcess,
    sources: *const SourceTable,
) {
    // SAFETY: caller exclusively owns this process before entry.
    unsafe { (*process).sources = sources };
}

pub use crate::entry::hirsel_core_os_run_with_sources;

/// Format a source site as `logical-name:line:column`, or `None` when unbound.
/// # Safety
/// Same borrowed table contract as `set_sources`.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn format_site(site: u64, sources: *const SourceTable) -> Option<String> {
    if sources.is_null() || site == 0 {
        return None;
    }
    // SAFETY: linked item/file indices and source byte boundaries are emitted by
    // our binder. UTF-8 was checked before source positions were assigned.
    unsafe {
        let sources = &*sources;
        if sources.files_len == source_positions::LINKED_TABLE {
            let base = sources.files.cast::<u8>();
            let header = &*base.cast::<[u8; source_positions::LINKED_HEADER_BYTES]>();
            let len = source_positions::linked_table_len(header)?;
            let bytes = std::slice::from_raw_parts(base, len);
            let (path, line, column) = source_positions::linked_position(bytes, site)?;
            return Some(format!("{path}:{line}:{column}"));
        }
        let rows = std::slice::from_raw_parts(sources.files, sources.files_len);
        let row = rows
            .partition_point(|file| file.start <= site)
            .checked_sub(1)?;
        let file = &rows[row];
        let offset = (site - file.start) as usize;
        let source = bytes(&file.source, sources.files);
        let (line, column) = if let Some(markers) = source.strip_prefix(&[source_positions::TAG]) {
            source_positions::position(markers, offset)
        } else if let Some(points) = source.strip_prefix(&[source_positions::POINTS_TAG]) {
            source_positions::point_position(points, offset)?
        } else {
            let prefix = &source[..offset];
            let line = prefix.iter().filter(|&&b| b == b'\n').count() + 1;
            let start = prefix
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |i| i + 1);
            // Characters, counted as the bytes that start one.
            let column = prefix[start..]
                .iter()
                .filter(|&&b| b & 0xc0 != 0x80)
                .count()
                + 1;
            (line, column)
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "the source table's paths are compiler-emitted from UTF-8 path text"
        )]
        let path = std::str::from_utf8_unchecked(bytes(&file.path, sources.files));
        Some(format!("{path}:{line}:{column}"))
    }
}

/// # Safety
/// Same borrowed table contract as set_sources; the cause pins its message.
/// Only the failure-report boundary calls this function.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn format_cause(cause: &Cause, sources: *const SourceTable) -> String {
    // SAFETY: cause's message and borrowed source table stay pinned through reporting.
    unsafe {
        match format_site(cause.site, sources) {
            Some(pos) => crate::abi_host::format_cause_at(cause, format_args!("{pos}")),
            None => crate::abi_host::format_cause(cause),
        }
    }
}

/// Format a recorded [`hirsel_rt_kernel::causes::Cell`] using its own recorded site data
/// owner when present, falling back to `host_sources` for host/immortal sites
/// (PACK-9.7). Never looks up live code or active slots.
///
/// # Safety
/// `cell` is live and pins its message and any recorded `CauseData` owner.
/// If `cell.site_owner()` is null, `host_sources` follows `set_sources`.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn format_cell(
    cell: &hirsel_rt_kernel::causes::Cell,
    host_sources: *const SourceTable,
) -> String {
    let site_owner = cell.site_owner();
    // SAFETY: when non-null, `cell` pins `site_owner` and its immutable `SourceTable`.
    let sources = if !site_owner.is_null() {
        unsafe { (*site_owner).source_table() }
    } else {
        host_sources
    };
    // SAFETY: `cell` pins its message and `sources` is live for this call.
    unsafe { format_cause(cell.cause(), sources) }
}

/// Build a typed [`hirsel_rt_kernel::outcome::CauseRecord`] for a recorded
/// [`hirsel_rt_kernel::causes::Cell`] using the same pinned source table and
/// cause fields as [`format_cell`].
///
/// # Safety
/// Same pinned `cell` and `host_sources` contract as [`format_cell`].
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn cell_record(
    cell: &hirsel_rt_kernel::causes::Cell,
    host_sources: *const SourceTable,
    root_limit: Option<u64>,
) -> hirsel_rt_kernel::outcome::CauseRecord {
    let site_owner = cell.site_owner();
    // SAFETY: when non-null, `cell` pins `site_owner` and its immutable `SourceTable`.
    let sources = if !site_owner.is_null() {
        unsafe { (*site_owner).source_table() }
    } else {
        host_sources
    };
    let cause = cell.cause();
    // SAFETY: `sources` and `cause` remain pinned through reporting.
    let site = unsafe { format_site(cause.site, sources) }.or_else(|| Some(cause.site.to_string()));
    let mut message = None;
    let mut detail = None;
    let mut requested = None;
    let mut available = None;
    // SAFETY: `cause` pins its canonical immutable UTF-8 message/detail slices.
    unsafe {
        if let Some(msg) = cause.message() {
            let data = if msg.len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(msg.data, msg.len as usize)
            };
            #[expect(
                clippy::disallowed_methods,
                reason = "a cause message is a Hirsel String, UTF-8 by construction"
            )]
            let text = std::str::from_utf8_unchecked(data);
            message = Some(text.to_owned());
            let assert_detail = hirsel_rt_kernel::causes::assert_detail(cause);
            if !assert_detail.is_empty() {
                detail = Some(assert_detail.to_owned());
            }
        } else if cause.kind() == hirsel_rt_kernel::cause::UNWRAP && cause.message.len != 0 {
            let bytes = std::slice::from_raw_parts(cause.message.data, cause.message.len as usize);
            #[expect(
                clippy::disallowed_methods,
                reason = "an unwrap's detail is the Show renderer's UTF-8 output, cut on a character boundary"
            )]
            let text = std::str::from_utf8_unchecked(bytes);
            detail = Some(text.to_owned());
        } else if cause.kind() == hirsel_rt_kernel::cause::CAPACITY {
            requested = Some(cause.message.data.addr() as u64);
            available = Some(cause.message.len);
        }
    }
    hirsel_rt_kernel::outcome::CauseRecord {
        kind: cause.kind(),
        site,
        message,
        detail,
        requested,
        available,
        root_limit,
    }
}

/// The kernel's line for a failed task whose handle is dropped unjoined
/// (`tasks::dropped`): its spawn site, then each cause, with the run's sources.
/// # Safety
/// `run` and `site_owner` are the dropping task's; every cell pins its owner.
#[cold]
#[unsafe(export_name = "hirsel_rt_tasks_format_dropped")]
unsafe fn format_dropped(
    run: *const hirsel_rt_kernel::process::Config,
    site_owner: *const hirsel_rt_kernel::cause_data::CauseData,
    spawn_site: u64,
    causes: &hirsel_rt_kernel::causes::Causes,
) -> String {
    // SAFETY: the run pins its source tables and the site owner its own.
    unsafe {
        let host = crate::entry::host_sources(run);
        let sources = if site_owner.is_null() {
            host
        } else {
            (*site_owner).source_table()
        };
        let spawned = format_site(spawn_site, sources).unwrap_or_else(|| spawn_site.to_string());
        let mut line = format!("dropped task spawned at {spawned} failed:");
        for cell in causes.iter_cells() {
            line.push(' ');
            line.push_str(&format_cell(cell, host));
        }
        line.push('\n');
        line
    }
}
