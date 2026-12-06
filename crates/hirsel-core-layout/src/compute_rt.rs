//! The Wasm32 compute runtime's surface (V2 R3, R4): the one Rust table of what
//! generated code may name in `compute-rt.a` and what the archive takes from the
//! closing unit. [`json`] renders it as the kit's `compute-rt.json`; the archive
//! build generates the runtime's `layout.h` from that file and audits every built
//! member against it, and `ComputeKit::open` refuses a kit whose file differs.

use crate::BuildTarget;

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
    entry("hirsel_rt_mulhi_u64", &[I64, I64], &[I64], true),
    entry("hirsel_rt_mulhi_s64", &[I64, I64], &[I64], true),
    entry("hirsel_rt_fma_f64", &[F64, F64, F64], &[F64], true),
    entry("hirsel_rt_fma_f32", &[F32, F32, F32], &[F32], true),
];

/// Symbols the archive takes from the closing unit of each module.
pub const PROFILE: &str = "hirsel_profile";
pub const IMPORTED_DATA: &[&str] = &[PROFILE];
pub const IMPORTS: &[Function] = &[
    // Runs the entry's step function on its frame, then the loop of W4.5.
    function("hirsel_entry_run", &[I32, I64], &[]),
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

/// Every constant `layout.h` defines, as `HIRSEL_<name>`.
pub fn layout() -> Vec<(String, u64)> {
    let mut words: Vec<(String, u64)> = [
        ("STATUS_FAILED", STATUS_FAILED),
        ("STATUS_ADDRESS", STATUS_ADDRESS),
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
