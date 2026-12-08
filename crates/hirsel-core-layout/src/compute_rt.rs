//! The Wasm32 compute runtime's surface (V2 R3, R4): the one Rust table of what
//! generated code may name in `compute-rt.a` and what the archive takes from the
//! closing unit. [`json`] renders it as the kit's `compute-rt.json`; the archive
//! build generates the runtime's `layout.h` from that file and audits every built
//! member against it, and `ComputeKit::open` refuses a kit whose file differs.

use crate::{BuildTarget, Handle};

/// A Wasm value type at the runtime boundary. Nothing else crosses it.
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

/// A function across the archive boundary.
#[derive(Clone, Copy, Debug)]
pub struct Function {
    pub name: &'static str,
    pub params: &'static [Value],
    pub results: &'static [Value],
}

/// An entry of R4.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub function: Function,
    /// W8.4: no path through the entry touches the step account, so a caller's
    /// step window survives the call without a flush.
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

/// W4.8: every step function, generated or the runtime's, is `void(i64 frame)`.
/// G0 replaced tail calls by the loop of the closing unit, so a step names the
/// frame that runs next in [`NEXT_FRAME`] (0 ends the chain) and returns.
pub const STEP: (&[Value], &[Value]) = (&[I64], &[]);

/// Fixed words the runtime defines and generated code reads or writes in place.
pub const STEPS_NOW: &str = "hirsel_steps_now";
pub const INVOCATION: &str = "hirsel_invocation";
pub const NEXT_FRAME: &str = "hirsel_next_frame";
pub const DATA: &[&str] = &[STEPS_NOW, INVOCATION, NEXT_FRAME];

/// The entries of R4. Each takes and returns scalars; a result past the first
/// goes to `hirsel_invocation.result`.
pub const ENTRIES: &[Entry] = &[
    entry("hirsel_rt_run", &[I32], &[], false),
    entry("hirsel_rt_root_step", STEP.0, STEP.1, true),
    entry("hirsel_rt_steps_out", &[I64], &[], false),
    entry("hirsel_rt_stop_address", &[], &[], true),
    entry("hirsel_rt_stop_null", &[], &[], true),
    entry("hirsel_rt_fma_f64", &[F64, F64, F64], &[F64], true),
    entry("hirsel_rt_fma_f32", &[F32, F32, F32], &[F32], true),
    // W6.1: a mechanical drop or release, run to completion on constant stack.
    entry("hirsel_rt_drop", &[I32, I32, I64], &[], false),
    entry("hirsel_rt_release", &[I32, I32, I64], &[], false),
    // W6.2: the worklist as a frame-form participant, for drops that can reach a hook.
    entry("hirsel_rt_drop_step", STEP.0, STEP.1, false),
    // D1: what a drop function calls. Neither reaches a drop function again.
    entry(
        "hirsel_rt_drop_push",
        &[I32, I32, I32, I32, I64, I64],
        &[],
        true,
    ),
    entry("hirsel_rt_drop_hook", &[I32, I32, I32], &[], true),
    // Allocation against the current payer. An entry that can refuse returns 0 and
    // leaves the room it had in `result[0]`; `hirsel_rt_region_alloc` leaves the
    // block's region entry in `result[1]`. Flags (`overflow`, `replace`) are i32.
    entry("hirsel_rt_allocate", &[I64, I64, I32, I32], &[I32], true),
    entry(
        "hirsel_rt_allocate_resource",
        &[I64, I64, I32, I64],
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
    entry("hirsel_rt_region_trim", &[I32, I64, I64], &[], true),
    entry("hirsel_rt_region_close", &[I32], &[], true),
    // A frame charge slot is `FRAME_CHARGE_BYTES` of guest memory in the frame.
    entry("hirsel_rt_frame_admit", &[I32, I64, I32, I32], &[I32], true),
    entry("hirsel_rt_frame_refund", &[I32], &[], true),
    entry("hirsel_rt_enter_bytes", &[I64], &[I32], true),
    entry("hirsel_rt_leave_bytes", &[], &[], true),
    // Failures: `cause(kind, site)`, `record(site, data, length, tag)` with the
    // tag from `CAUSE_KIND_START`, and an unwrap's rendered detail.
    entry("hirsel_rt_cause", &[I32, I64], &[], true),
    entry("hirsel_rt_record", &[I64, I64, I64, I64], &[], true),
    entry("hirsel_rt_unwrap", &[I64, I32, I32], &[], true),
    entry("hirsel_rt_isolate_enter", &[], &[I32], true),
    entry("hirsel_rt_isolate_leave", &[], &[], true),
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
    // Map hashing under the invocation's keys. A stream is `MAP_STREAM_BYTES` of
    // guest memory at its address.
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
    // Kernels, on guest bytes in place.
    entry("hirsel_rt_sha256_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha512_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha1_blocks", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_sha1_compress", &[I32, I32, I64], &[], true),
    entry("hirsel_rt_crc32c", &[I32, I32, I64], &[I32], true),
    entry("hirsel_rt_crc64nvme", &[I64, I32, I64], &[I64], true),
    entry("hirsel_rt_crc32c_combine", &[I32, I32, I64], &[I32], true),
    entry(
        "hirsel_rt_crc64nvme_combine",
        &[I64, I64, I64],
        &[I64],
        true,
    ),
    entry("hirsel_rt_xxh3_short", &[I32, I64], &[I64], true),
    entry("hirsel_rt_xxh3_stripes", &[I32, I32, I32, I64], &[], true),
    // Returns 0 after a stop; otherwise 1 with the outcome in `result[0..3]`.
    entry("hirsel_rt_argon2id", ARGON2ID, &[I32], false),
    // A verify whose span does not fit stops the invocation (status 2).
    entry("hirsel_rt_ed25519_verify", VERIFY, &[I64], true),
    entry("hirsel_rt_p256_verify", VERIFY, &[I64], true),
    entry("hirsel_rt_p256_verify_der", VERIFY, &[I64], true),
    entry("hirsel_rt_p384_verify", VERIFY, &[I64], true),
    entry("hirsel_rt_p384_verify_der", VERIFY, &[I64], true),
    entry(
        "hirsel_rt_rsa_verify_pkcs1_sha256",
        RSA_VERIFY,
        &[I64],
        true,
    ),
    entry("hirsel_rt_rsa_verify_pss_sha256", RSA_VERIFY, &[I64], true),
    // The packet entries live in their own member, so that only a module that
    // names one links the packet provider. Each returns the value with tag, code
    // and available in `result[0..2]`; the caller tests for a stop, then raises
    // cause 1 at its own site on tag 255.
    entry("hirsel_rt_packet_import", &[I64, I64, I64], &[I64], true),
    entry(
        "hirsel_rt_packet_sealer",
        &[I64, I64, I64, I64],
        &[I64],
        true,
    ),
    entry("hirsel_rt_packet_opener", &[I64, I64], &[I64], true),
    entry("hirsel_rt_packet_retire", &[I64, I64], &[I64], true),
    // `(sealer, sequence, plain, from, out, header_at, extra)`.
    entry("hirsel_rt_packet_seal_into", &[I64; 7], &[I64], true),
    // `(opener, domain, sequence, sealed, header_at, at, extra, out)`.
    entry("hirsel_rt_packet_open_into", &[I64; 8], &[I64], true),
];

/// `grow(carrier, charge, overflow, size, align, capacity, moved)`. A free
/// refunds the charge its block records.
const GROW: &[Value] = &[I32, I64, I32, I64, I32, I64, I64];
/// Password, salt, key and data spans; memory KiB, passes, lanes; output length,
/// output carrier, site.
const ARGON2ID: &[Value] = &[
    I32, I64, I32, I64, I32, I64, I32, I64, I64, I64, I64, I64, I32, I64,
];
/// `(address, length)` spans in the kernel's order: key, message, signature;
/// for RSA, modulus, exponent, message, signature.
const VERIFY: &[Value] = &[I32, I64, I32, I64, I32, I64];
const RSA_VERIFY: &[Value] = &[I32, I64, I32, I64, I32, I64, I32, I64];

/// Symbols the archive takes from the closing unit of each module.
pub const PROFILE: &str = "hirsel_profile";
pub const IMPORTED_DATA: &[&str] = &[PROFILE];
pub const IMPORTS: &[Function] = &[
    // Runs the entry's step function on its frame, then the loop of W4.5.
    function("hirsel_entry_run", &[I32, I64], &[]),
    // D1: `hirsel_drop_dispatch(number, drop_frame, address, index, limit)` runs the
    // drop function `number` names on element `index` of `limit` at `address`, or on
    // the one value there when `limit` is 0. It returns 0, or the step function of a
    // hook to run next with the argument `hirsel_rt_drop_hook` recorded. A number
    // with nothing to drop returns 0. Type numbers name their own type's drop.
    // A drop function calls `hirsel_rt_drop_hook` after its last push: an item
    // pushed later would run before the hook's grant payer is given back.
    function("hirsel_drop_dispatch", &[I32, I32, I32, I64, I64], &[I32]),
];

/// The compute ABI's exports, unchanged by V2.
pub const EXPORTS: &[Function] = &[
    function("hc_control", &[], &[I32]),
    function("hc_begin", &[I32, I32, I64, I64, I64, I64], &[I32]),
    function("hc_run", &[], &[I32]),
    function("hc_detail", &[I32], &[I32]),
    function("hc_release", &[], &[I32]),
    function("hc_close", &[], &[I32]),
    function("hc_fixture_grants", &[], &[I32]),
];

/// Status words (§1.9): 1 failed, then the stops.
pub const STATUS_FAILED: u64 = 1;
pub const STATUS_ADDRESS: u64 = 2;
/// An `address` would leave a null pointer (FAIL-15 `Null`).
pub const STATUS_NULL: u64 = 3;
pub const STATUS_ENGINE: u64 = 4;
pub const STATUS_COUNTER: u64 = 5;

/// W4.1: the frame header, then 8-byte transfer cells.
pub const FRAME_RESUME: u64 = 0;
pub const FRAME_PARENT: u64 = 4;
pub const FRAME_PC: u64 = 8;
pub const FRAME_CALLER_SITE: u64 = 16;
pub const FRAME_HEADER: u64 = 24;
pub const FRAME_ALIGN: u64 = 16;
pub const FRAME_CELL: u64 = 8;
/// The root frame sits at the base of `activations[]`; the entry frame follows.
pub const ROOT_FRAME_BYTES: u64 = FRAME_HEADER.next_multiple_of(FRAME_ALIGN);

/// The public prefix of `hirsel_invocation`.
pub const INVOCATION_STATUS: u64 = 0;
pub const INVOCATION_FAILED: u64 = 4;
pub const INVOCATION_STACK_LIMIT: u64 = 8;
pub const INVOCATION_RESULT: u64 = 16;
pub const INVOCATION_BYTES: u64 = 48;

/// `hirsel_profile`, which the closing unit defines for its module.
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

/// The cells of an entry frame, in the order the boundary writes them; the
/// entry's refusal kind comes back in cell 0.
pub const ENTRY_CELLS: &[&str] = &[
    "SOURCE",
    "INPUT_BYTES",
    "RESULT",
    "DETAIL",
    "STATE",
    "SEND",
    "RECEIVE",
];

/// Whether a compute module has `handle` (a present leaf, cli.md "Compute
/// admission"): `Causes` always, `Secret` and `Media` in the packet fixture.
/// No operation admitted in a compute module makes an absent leaf, so no value of
/// one exists there and its drop does nothing.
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
        | Handle::Capability
        | Handle::HostFile
        | Handle::Socket
        | Handle::Flow
        | Handle::Held => false,
    }
}

/// Worklist item kinds (D2). `TYPED` items run a drop function through
/// `hirsel_drop_dispatch`; the runtime runs every other kind itself.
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

/// The drop step's frame (W6.2): the header, then the first item as three cells
/// the caller writes, then the runtime's own state and the inline items. A hook's
/// frame follows at `DROP_FRAME_STRIDE` with its argument in cell 0.
pub const DROP_FRAME_KIND: u64 = 0;
pub const DROP_FRAME_AUX: u64 = 1;
pub const DROP_FRAME_AT: u64 = 2;
pub const DROP_ITEM_BYTES: u64 = 32;
pub const DROP_INLINE_ITEMS: u64 = 16;
pub const DROP_FRAME_BYTES: u64 =
    FRAME_HEADER + 3 * FRAME_CELL + 24 + DROP_INLINE_ITEMS * DROP_ITEM_BYTES;
pub const DROP_FRAME_STRIDE: u64 = DROP_FRAME_BYTES.next_multiple_of(FRAME_ALIGN);
/// An `own fn` carrier: the code word, then the environment's address.
pub const OWN_FN_ENV: u64 = crate::PhysicalLayout::Wasm32.pointer_bytes();
/// A frame charge slot: the charge it holds, then whether it is active (u32).
pub const FRAME_CHARGE_BYTES: u64 = 16;
pub const FRAME_CHARGE_ACTIVE: u64 = 8;
/// A map hash stream: four SipHash lanes, then the byte count.
pub const MAP_STREAM_BYTES: u64 = 40;

/// Every constant `layout.h` defines, as `HIRSEL_<name>`.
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

/// The kit's `compute-rt.json`: one key per line, so a change reads as a diff.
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
