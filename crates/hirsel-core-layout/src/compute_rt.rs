//! Authoritative Wasm32 compute runtime ABI table used to generate `compute-rt.json` and `layout.h`.

use crate::{BuildTarget, Handle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    I32,
    I64,
    F32,
    F64,
    V128,
}

impl Value {
    pub fn name(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::V128 => "v128",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Function {
    pub name: &'static str,
    pub params: &'static [Value],
    pub results: &'static [Value],
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub function: Function,
    /// Never touches the step account, so a caller's step window survives without a flush.
    pub neutral: bool,
}

use Value::{F32, F64, I32, I64};

const fn function(
    name: &'static str,
    params: &'static [Value],
    results: &'static [Value],
) -> Function {
    Function {
        name,
        params,
        results,
    }
}

const fn entry(
    name: &'static str,
    params: &'static [Value],
    results: &'static [Value],
    neutral: bool,
) -> Entry {
    Entry {
        function: function(name, params, results),
        neutral,
    }
}

/// Every step function returns after writing the next frame to [`NEXT_FRAME`] (0 ends the chain).
pub const STEP: (&[Value], &[Value]) = (&[I64], &[]);

pub const STEPS_NOW: &str = "hirsel_steps_now";
pub const INVOCATION: &str = "hirsel_invocation";
pub const NEXT_FRAME: &str = "hirsel_next_frame";
pub const DATA: &[&str] = &[STEPS_NOW, INVOCATION, NEXT_FRAME];

/// Extra results past the first are written to `hirsel_invocation.result`.
pub const ENTRIES: &[Entry] = &[
    entry("hirsel_rt_run", &[I32], &[], false),
    entry("hirsel_rt_root_step", STEP.0, STEP.1, true),
    entry("hirsel_rt_steps_out", &[I64], &[], false),
    entry("hirsel_rt_stop_address", &[], &[], true),
    entry("hirsel_rt_stop_null", &[], &[], true),
    entry("hirsel_rt_fma_f64", &[F64, F64, F64], &[F64], true),
    entry("hirsel_rt_fma_f32", &[F32, F32, F32], &[F32], true),
    entry("hirsel_rt_drop", &[I32, I32, I64], &[], false),
    entry("hirsel_rt_release", &[I32, I32, I64], &[], false),
    entry("hirsel_rt_drop_step", STEP.0, STEP.1, false),
    entry(
        "hirsel_rt_drop_push",
        &[I32, I32, I32, I32, I64, I64],
        &[],
        true,
    ),
    entry("hirsel_rt_drop_hook", &[I32, I32, I32], &[], true),
    // Refusing alloc entries return 0 with available room in `result[0]`.
    entry("hirsel_rt_ct_barrier", &[I64], &[I64], true),
    entry(
        "hirsel_rt_allocate_private",
        &[I64, I64, I32, I32],
        &[I32],
        true,
    ),
    entry("hirsel_rt_allocate", &[I64, I64, I32, I32], &[I32], true),
    entry(
        "hirsel_rt_allocate_resource",
        &[I64, I64, I32, I64, I32],
        &[I32],
        true,
    ),
    entry("hirsel_rt_lend", &[I32, I64, I64, I32], &[I32], true),
    entry("hirsel_rt_free_value", &[I32], &[], true),
    entry("hirsel_rt_promote_frame", &[I32, I64], &[], true),
    entry("hirsel_rt_grow", GROW, &[I32], true),
    entry("hirsel_rt_region_open", &[], &[I32], true),
    entry(
        "hirsel_rt_region_alloc",
        &[I32, I64, I64, I32, I32],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_begin_build",
        &[I32, I32, I32, I64, I64, I64, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_receive_build",
        &[I32, I64, I64, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_begin_append",
        &[I32, I32, I32, I64, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_writer_receive_append",
        &[I32, I64, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_writer_push", &[I32, I32, I32, I64], &[I32], true),
    entry(
        "hirsel_rt_writer_scalar",
        &[I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_close_sequence",
        &[I32, I32, I32, I32, I32, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_writer_emit_leaf",
        &[I32, I32, I32, I32, I32, I64, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_close_text",
        &[I32, I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_completed",
        &[I32, I32, I64, I32, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_writer_plain",
        &[I32, I32, I64, I64, I64, I64],
        &[I32],
        false,
    ),
    entry("hirsel_rt_writer_last", &[I32, I32, I64], &[I32], true),
    entry(
        "hirsel_rt_locator_element",
        &[I32, I32, I64, I32, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_locator_field",
        &[I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_sequence_offsets",
        &[I32, I32, I32, I32, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_clone_locator",
        &[I32, I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_text_copy_in",
        &[I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_finish_builder", &[I32, I32, I64], &[], true),
    entry(
        "hirsel_rt_seal_builder",
        &[I32, I32, I64, I64, I64, I64, I64, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_freeze_span", &[I32, I32, I64], &[I32], true),
    entry(
        "hirsel_rt_locator_step",
        &[I32, I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_seq_index_element",
        &[I32, I32, I64, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_emit_plain",
        &[I32, I32, I32, I32, I32, I32, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_writer_case", &[I32, I32, I64, I64], &[I32], true),
    entry(
        "hirsel_rt_writer_begin_field",
        &[I32, I32, I32, I64, I64, I64, I64],
        &[I32],
        false,
    ),
    entry(
        "hirsel_rt_writer_receive_field",
        &[I32, I64, I64, I64, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_field_scalar",
        &[I32, I32, I32, I64, I64, I64, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_field_value",
        &[I32, I32, I32, I64, I64, I32, I64],
        &[I32],
        true,
    ),
    entry(
        "hirsel_rt_writer_finish_record",
        &[I32, I32, I32, I32, I64, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_region_trim", &[I32, I64, I64], &[], true),
    entry("hirsel_rt_region_close", &[I32], &[], true),
    entry("hirsel_rt_frame_admit", &[I32, I64, I32, I32], &[I32], true),
    entry("hirsel_rt_frame_refund", &[I32], &[], true),
    entry("hirsel_rt_enter_bytes", &[I64], &[I32], true),
    entry("hirsel_rt_leave_bytes", &[], &[], true),
    entry("hirsel_rt_cause", &[I32, I64], &[], true),
    entry("hirsel_rt_record", &[I64, I64, I64, I64], &[], true),
    entry("hirsel_rt_unwrap", &[I64, I32, I32], &[], true),
    entry("hirsel_rt_isolate_enter", &[], &[I32], true),
    entry("hirsel_rt_isolate_leave", &[], &[], true),
    entry("hirsel_rt_fail_causes", &[I32], &[I32], true),
    entry("hirsel_rt_isolate_catch", &[], &[I32], false),
    entry("hirsel_rt_step_enter", &[I64], &[I32], false),
    entry("hirsel_rt_step_leave", &[], &[], false),
    entry("hirsel_rt_step_catch", &[], &[I32], false),
    entry("hirsel_rt_work_steps", &[I64, I64, I64, I64], &[I32], false),
    entry("hirsel_rt_dest_id", &[], &[I64], true),
    entry(
        "hirsel_rt_compare_bytes",
        &[I32, I64, I32, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_glue_mark", &[], &[I64], true),
    entry(
        "hirsel_rt_glue_push",
        &[I32, I32, I64, I64, I64, I64],
        &[],
        true,
    ),
    entry(
        "hirsel_rt_glue_pop",
        &[I64, I32, I32, I64, I64, I64, I64],
        &[I32],
        true,
    ),
    entry("hirsel_rt_glue_cut", &[I64], &[], true),
    entry("hirsel_rt_map_hash_word", &[I64], &[I64], true),
    entry("hirsel_rt_map_strong_word", &[I64], &[I64], true),
    entry("hirsel_rt_map_hash_bytes", &[I32, I64], &[I64], true),
    entry("hirsel_rt_map_strong_bytes", &[I32, I64], &[I64], true),
    entry("hirsel_rt_map_place_word", &[I64], &[I64], true),
    entry("hirsel_rt_map_place_bytes", &[I32, I64], &[I64], true),
    entry("hirsel_rt_map_hash_start", &[I32], &[], true),
    entry("hirsel_rt_map_strong_start", &[I32], &[], true),
    entry("hirsel_rt_map_add_word", &[I32, I64], &[], true),
    entry("hirsel_rt_map_add_bytes", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_map_finish", &[I32], &[I64], true),
    entry("hirsel_rt_sha256_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha512_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha1_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha1_compress", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_xxh3_short", &[I32, I64], &[I64], true),
    entry("hirsel_rt_xxh3_stripes", &[I32, I32, I32, I64], &[], true),
    entry("hirsel_rt_xxh3_blocks", &[I32, I32, I32, I64], &[], true),
    // Packet entries live in a separate archive member so modules that omit them do not link the packet provider.
    entry("hirsel_rt_packet_import", &[I64, I64, I64], &[I64], true),
    entry(
        "hirsel_rt_packet_sealer",
        &[I64, I64, I64, I64],
        &[I64],
        true,
    ),
    entry("hirsel_rt_packet_opener", &[I64, I64], &[I64], true),
    entry("hirsel_rt_packet_retire", &[I64, I64], &[I64], true),
    entry("hirsel_rt_packet_seal_into", &[I64; 7], &[I64], true),
    entry("hirsel_rt_packet_open_into", &[I64; 8], &[I64], true),
];

const GROW: &[Value] = &[I32, I64, I32, I64, I32, I64, I64];
pub const PROFILE: &str = "hirsel_profile";
pub const IMPORTED_DATA: &[&str] = &[PROFILE];
pub const IMPORTS: &[Function] = &[
    function("hirsel_entry_run", &[I32, I64], &[]),
    // Drop functions must call `hirsel_rt_drop_hook` after their last push so later pushes cannot run before the hook's grant payer returns.
    function("hirsel_drop_dispatch", &[I32, I32, I32, I64, I64], &[I32]),
];

pub const EXPORTS: &[Function] = &[
    function("hc_control", &[], &[I32]),
    function("hc_begin", &[I32, I32, I64, I64, I64, I64], &[I32]),
    function("hc_run", &[], &[I32]),
    function("hc_detail", &[I32], &[I32]),
    function("hc_release", &[], &[I32]),
    function("hc_close", &[], &[I32]),
    function("hc_fixture_grants", &[], &[I32]),
];

pub const STATUS_FAILED: u64 = 1;
pub const STATUS_ADDRESS: u64 = 2;
pub const STATUS_NULL: u64 = 3;
pub const STATUS_ENGINE: u64 = 4;
pub const STATUS_COUNTER: u64 = 5;

pub const FRAME_RESUME: u64 = 0;
pub const FRAME_PARENT: u64 = 4;
pub const FRAME_PC: u64 = 8;
pub const FRAME_CALLER_SITE: u64 = 16;
pub const FRAME_HEADER: u64 = 24;
pub const FRAME_ALIGN: u64 = 16;
pub const FRAME_CELL: u64 = 8;
pub const ROOT_FRAME_BYTES: u64 = FRAME_HEADER.next_multiple_of(FRAME_ALIGN);

pub const INVOCATION_STATUS: u64 = 0;
pub const INVOCATION_FAILED: u64 = 4;
pub const INVOCATION_STACK_LIMIT: u64 = 8;
pub const INVOCATION_RESULT: u64 = 16;
pub const INVOCATION_BYTES: u64 = 48;

pub const PROFILE_FIELDS: &[(&str, u64)] = &[
    ("MEMORY_BYTES", 0),
    ("STACK_BYTES", 8),
    ("CLEANUP_BYTES", 12),
    ("WIRE_INPUT_BYTES", 16),
    ("ENTRY_COUNT", 20),
    ("ENTRY_ROLES", 24),
    ("ACTIVATIONS", 28),
    ("ACTIVATIONS_BYTES", 32),
    ("MAP_KEY", 36),
    ("PACKET_FIXTURE", 40),
];
pub const PROFILE_BYTES: u64 = 48;

pub const ENTRY_CELLS: &[&str] = &[
    "SOURCE",
    "INPUT_BYTES",
    "RESULT",
    "DETAIL",
    "STATE",
    "SEND",
    "RECEIVE",
];

pub fn present(handle: Handle, packet_fixture: bool) -> bool {
    match handle {
        Handle::Causes => true,
        Handle::Secret | Handle::Media => packet_fixture,
        Handle::Task
        | Handle::Sender
        | Handle::Receiver
        | Handle::Latest
        | Handle::Client
        | Handle::Inbox
        | Handle::PostedPublisher
        | Handle::PostedReader
        | Handle::Capability
        | Handle::HostFile
        | Handle::Socket
        | Handle::Flow
        | Handle::Held
        | Handle::Cores => false,
    }
}

pub const DROP_KINDS: &[&str] = &[
    "TYPED",
    "FREE_RESOURCE",
    "FINALIZER_END",
    "FREE_SEQ",
    "FREE_BOX",
    "SEQ_START",
    "MAP_START",
    "COLUMNS_START",
    "BOX",
    "COUNTED",
    "RELEASE_NODE",
    "OWN_FN",
    "CAUSES",
    "FROZEN_BYTES",
    "PACKET_OWNER",
    "PACKET_GRANT",
];

pub const DROP_FRAME_KIND: u64 = 0;
pub const DROP_FRAME_AUX: u64 = 1;
pub const DROP_FRAME_AT: u64 = 2;
pub const DROP_FRAME_INDEX: u64 = 3;
pub const DROP_FRAME_LIMIT: u64 = 4;
pub const DROP_FRAME_CELLS: u64 = 5;
pub const DROP_ITEM_BYTES: u64 = 32;
pub const DROP_INLINE_ITEMS: u64 = 16;
pub const DROP_FRAME_BYTES: u64 =
    FRAME_HEADER + DROP_FRAME_CELLS * FRAME_CELL + 24 + DROP_INLINE_ITEMS * DROP_ITEM_BYTES;
pub const DROP_FRAME_STRIDE: u64 = DROP_FRAME_BYTES.next_multiple_of(FRAME_ALIGN);
pub const OWN_FN_ENV: u64 = crate::PhysicalLayout::Wasm32.pointer_bytes();
pub const FRAME_CHARGE_BYTES: u64 = 16;
pub const FRAME_CHARGE_ACTIVE: u64 = 8;
pub const MAP_STREAM_BYTES: u64 = 40;

pub fn layout() -> Vec<(String, u64)> {
    let mut words: Vec<(String, u64)> = [
        ("STATUS_FAILED", STATUS_FAILED),
        ("STATUS_ADDRESS", STATUS_ADDRESS),
        ("STATUS_NULL", STATUS_NULL),
        ("STATUS_ENGINE", STATUS_ENGINE),
        ("STATUS_COUNTER", STATUS_COUNTER),
        ("FRAME_RESUME", FRAME_RESUME),
        ("FRAME_PARENT", FRAME_PARENT),
        ("FRAME_PC", FRAME_PC),
        ("FRAME_CALLER_SITE", FRAME_CALLER_SITE),
        ("FRAME_HEADER", FRAME_HEADER),
        ("FRAME_ALIGN", FRAME_ALIGN),
        ("FRAME_CELL", FRAME_CELL),
        ("ROOT_FRAME_BYTES", ROOT_FRAME_BYTES),
        ("INVOCATION_STATUS", INVOCATION_STATUS),
        ("INVOCATION_FAILED", INVOCATION_FAILED),
        ("INVOCATION_STACK_LIMIT", INVOCATION_STACK_LIMIT),
        ("INVOCATION_RESULT", INVOCATION_RESULT),
        ("INVOCATION_BYTES", INVOCATION_BYTES),
        ("PROFILE_BYTES", PROFILE_BYTES),
        ("CAUSE_KIND_START", crate::abi_layout::CAUSE_KIND_START),
        ("CAUSE_CHARGE", crate::charge::CAUSE_CELL),
        ("FRAME_LIST_LINK_BYTES", crate::FRAME_LIST_LINK_BYTES),
        ("MAP_MIX", crate::map_index::MIX),
        ("DROP_FRAME_KIND", DROP_FRAME_KIND),
        ("DROP_FRAME_AUX", DROP_FRAME_AUX),
        ("DROP_FRAME_AT", DROP_FRAME_AT),
        ("DROP_FRAME_INDEX", DROP_FRAME_INDEX),
        ("DROP_FRAME_LIMIT", DROP_FRAME_LIMIT),
        ("DROP_FRAME_CELLS", DROP_FRAME_CELLS),
        ("DROP_ITEM_BYTES", DROP_ITEM_BYTES),
        ("DROP_INLINE_ITEMS", DROP_INLINE_ITEMS),
        ("DROP_FRAME_BYTES", DROP_FRAME_BYTES),
        ("DROP_FRAME_STRIDE", DROP_FRAME_STRIDE),
        ("OWN_FN_ENV", OWN_FN_ENV),
        ("FRAME_CHARGE_BYTES", FRAME_CHARGE_BYTES),
        ("FRAME_CHARGE_ACTIVE", FRAME_CHARGE_ACTIVE),
        ("MAP_STREAM_BYTES", MAP_STREAM_BYTES),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    words.extend(
        PROFILE_FIELDS
            .iter()
            .map(|(name, offset)| (format!("PROFILE_{name}"), *offset)),
    );
    words.extend(
        DROP_KINDS
            .iter()
            .enumerate()
            .map(|(kind, name)| (format!("DROP_{name}"), kind as u64)),
    );
    words.extend(
        ENTRY_CELLS
            .iter()
            .enumerate()
            .map(|(cell, name)| (format!("ENTRY_{name}"), cell as u64)),
    );
    words
}

pub fn json() -> String {
    let quoted = |names: &[&str]| {
        names
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let values =
        |values: &[Value]| quoted(&values.iter().map(|value| value.name()).collect::<Vec<_>>());
    let function = |f: &Function| {
        format!(
            "{{\"name\": \"{}\", \"params\": [{}], \"results\": [{}]",
            f.name,
            values(f.params),
            values(f.results),
        )
    };
    let lines = |lines: Vec<String>| lines.join(",\n");
    let functions = |functions: &[Function]| {
        lines(
            functions
                .iter()
                .map(|f| format!("    {}}}", function(f)))
                .collect(),
        )
    };
    let entries = lines(
        ENTRIES
            .iter()
            .map(|e| {
                format!(
                    "    {}, \"neutral\": {}}}",
                    function(&e.function),
                    e.neutral
                )
            })
            .collect(),
    );
    let layout = layout()
        .into_iter()
        .map(|(name, value)| format!("    \"{name}\": {value}"))
        .collect::<Vec<_>>()
        .join(",\n");
    format!(
        "{{\n  \"features\": \"{features}\",\n  \"cpu\": \"mvp\",\n  \"step\": {{\"params\": [{step_params}], \"results\": [{step_results}]}},\n  \"data\": [{data}],\n  \"imported_data\": [{imported_data}],\n  \"entries\": [\n{entries}\n  ],\n  \"imports\": [\n{imports}\n  ],\n  \"exports\": [\n{exports}\n  ],\n  \"layout\": {{\n{layout}\n  }}\n}}\n",
        features = BuildTarget::Wasm32.llvm_features(),
        step_params = values(STEP.0),
        step_results = values(STEP.1),
        data = quoted(DATA),
        imported_data = quoted(IMPORTED_DATA),
        imports = functions(IMPORTS),
        exports = functions(EXPORTS),
    )
}

#[cfg(test)]
#[test]
fn compute_kit_surface_matches_compiler() {
    let kit_surface = include_str!("../../../tools/native-toolchain/wasm32/rt/compute-rt.json");
    assert_eq!(
        json(),
        kit_surface,
        "refresh the Wasm32 compute kit manifest"
    );
}
