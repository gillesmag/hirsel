pub const CONTEXT_CURRENT_LIMIT: usize = 0;
pub const OS_CONFIG_BYTES: u32 = 312;
pub const OS_CONFIG_CORES: i32 = 304;
pub const OS_CONFIG_FOREIGN_PINS_LEN: i32 = 296;
pub const OS_CONFIG_FOREIGN_PINS: i32 = 288;
pub const OS_CONFIG_WORKERS: i32 = 280;
pub const OS_CONFIG_PLACE_OPS: i32 = 272;
pub const OS_CONFIG_PLACES_OPS: i32 = 264;
pub const OS_CONFIG_LOADERS: i32 = 256;
pub const OS_CONFIG_CRED_OPS: i32 = 248;
pub const OS_CONFIG_STDIN_SECRET_OPS: i32 = 240;
pub const OS_CONFIG_COMPILER_OPS: i32 = 232;
pub const OS_CONFIG_PLACE: i32 = 224;
pub const OS_CONFIG_REVISION: i32 = 216;
pub const OS_CONFIG_CRED_GRANTS: i32 = 200;
pub const OS_CONFIG_CRED_GRANTS_LEN: i32 = 208;
pub const OS_CONFIG_EXEC_BINDINGS: i32 = 176;
pub const OS_CONFIG_EXEC_BINDINGS_LEN: i32 = 184;
pub const OS_CONFIG_EXEC_OPS: i32 = 192;
pub const OS_CONFIG_ENV_PATTERNS: i32 = 152;
pub const OS_CONFIG_ENV_PATTERNS_LEN: i32 = 160;
pub const OS_CONFIG_ENV_OPS: i32 = 168;
pub const OS_CONFIG_SECRET_OPS: i32 = 144;
pub const OS_CONFIG_SECRET_GRANTS: i32 = 128;
pub const OS_CONFIG_SECRET_GRANTS_LEN: i32 = 136;
pub const OS_CONFIG_NET_RULES: i32 = 72;
pub const OS_CONFIG_NET_RULES_LEN: i32 = 80;
pub const OS_CONFIG_ROOT_LIMIT: i32 = 0;
pub const OS_CONFIG_ARGS: i32 = 8;
pub const OS_CONFIG_ARGS_LEN: i32 = 16;
pub const OS_CONFIG_DIRECTORIES: i32 = 24;
pub const OS_CONFIG_DIRECTORIES_LEN: i32 = 32;
pub const OS_CONFIG_GRANT_MASK: i32 = 40;
pub const OS_CONFIG_STREAMS: i32 = 48;
pub const OS_CONFIG_PARAMETERS: i32 = 56;
pub const OS_CONFIG_PARAMETERS_LEN: i32 = 64;
pub const OS_CONFIG_TARGET: i32 = 88;
pub const OS_CONFIG_TARGET_LEN: i32 = 96;
pub const OS_CONFIG_DIRECTORY_OPS: i32 = 104;
pub const OS_CONFIG_PROCESS_OPS: i32 = 112;
pub const OS_CONFIG_SOCKET_ACTIVATION: i32 = 120;
pub const PROCESS_CONFIG_GRANTS: i32 = 24;
pub const FOREIGN_KIND_BYTES: usize = 24;
pub const FOREIGN_KIND_RELEASE: u32 = 0;
pub const FOREIGN_KIND_WAITS: usize = 8;
pub const FOREIGN_KIND_INTERFACE: usize = 12;
pub const FOREIGN_KIND_CONTAINED: u32 = 16;
pub const FOREIGN_CALL_BYTES: usize = 40;
pub const FOREIGN_CALL_THUNK: u32 = 0;
pub const FOREIGN_CALL_PARAMETERS: u32 = 8;
pub const FOREIGN_CALL_COUNT: usize = 16;
pub const FOREIGN_CALL_NEW: u32 = 24;
pub const FOREIGN_CALL_RESULT: usize = 32;
pub const FOREIGN_CALL_WAITS: usize = 33;
pub const FOREIGN_CALL_RELEASE: usize = 34;
pub const FOREIGN_CALL_INTERFACE: usize = 36;
pub const FOREIGN_PARAMETER_BYTES: usize = 16;
pub const FOREIGN_PARAMETER_DIR: usize = 8;
pub const FOREIGN_RESULT_F32: u8 = 1;
pub const FOREIGN_RESULT_F64: u8 = 2;
pub const CONTAINED_MODULE_BYTES: usize = 40;
pub const CONTAINED_MODULE_ARTIFACT: u32 = 0;
pub const CONTAINED_MODULE_LEN: usize = 8;
pub const CONTAINED_MODULE_LOAN_AREA: u32 = 16;
pub const CONTAINED_MODULE_LOAN_AREA_LEN: usize = 24;
pub const CONTAINED_MODULE_OPERATIONS: u32 = 32;
pub const CONTAINED_CALL_BYTES: usize = 64;
pub const CONTAINED_CALL_MODULE: u32 = 0;
pub const CONTAINED_CALL_NAME: u32 = 8;
pub const CONTAINED_CALL_NAME_LEN: usize = 16;
pub const CONTAINED_CALL_PARAMETERS: u32 = 24;
pub const CONTAINED_CALL_TYPES: u32 = 32;
pub const CONTAINED_CALL_COUNT: usize = 40;
pub const CONTAINED_CALL_NEW: u32 = 48;
pub const CONTAINED_CALL_RESULT: usize = 56;
pub const CONTAINED_CALL_RELEASE: usize = 57;
pub const CONTAINED_ARG_U8: u8 = 1;
pub const CONTAINED_ARG_U16: u8 = 2;
pub const CONTAINED_ARG_U32: u8 = 3;
pub const CONTAINED_ARG_I8: u8 = 4;
pub const CONTAINED_ARG_I16: u8 = 5;
pub const CONTAINED_ARG_I32: u8 = 6;
pub const CONTAINED_ARG_I64: u8 = 7;
pub const CONTAINED_ARG_F32: u8 = 8;
pub const CONTAINED_ARG_F64: u8 = 9;
pub const CONTAINED_ARG_VIEW: u8 = 10;
pub const CONTAINED_ARG_MUT: u8 = 11;
pub const CONTAINED_ARG_HANDLE: u8 = 12;
pub const CONTAINED_RESULT_UNIT: u8 = 0;
pub const CONTAINED_RESULT_I32: u8 = 1;
pub const CONTAINED_RESULT_I64: u8 = 2;
pub const CONTAINED_RESULT_F32: u8 = 3;
pub const CONTAINED_RESULT_F64: u8 = 4;
pub const CONTAINED_RESULT_NEW: u8 = 5;
/// Address slots hold relocated 64-bit target pointers; never serialized in recipes.
pub mod contained_v3 {
    use std::mem::{align_of, offset_of};

    #[repr(C, align(8))]
    pub struct ContainedModuleV3 {
        pub artifact: u64,
        pub len: u64,
        pub loan_area: u64,
        pub loan_area_len: u64,
        pub operations: u64,
        pub imports: u64,
        pub import_count: u64,
    }

    #[repr(C, align(8))]
    pub struct ContainedCallV3 {
        pub module: u64,
        pub name: u64,
        pub name_len: u64,
        pub parameters: u64,
        pub types: u64,
        pub count: u64,
        pub new_kind: u64,
        pub result: u8,
        pub release: u8,
    }

    #[repr(C, align(8))]
    pub struct ContainedImportRowV3 {
        pub mod_ptr: u64,
        pub mod_len: u64,
        pub field_ptr: u64,
        pub field_len: u64,
        pub lanes_ptr: u64,
        pub param_count: u64,
        pub result_tag: u8,
        pub reserved: [u8; 7],
        pub fn_ptr: u64,
    }

    pub const MODULE_BYTES: usize = 56;
    pub const MODULE_ARTIFACT: u32 = 0;
    pub const MODULE_LEN: usize = 8;
    pub const MODULE_LOAN_AREA: u32 = 16;
    pub const MODULE_LOAN_AREA_LEN: usize = 24;
    pub const MODULE_OPERATIONS: u32 = 32;
    pub const MODULE_IMPORTS: u32 = 40;
    pub const MODULE_IMPORT_COUNT: usize = 48;

    pub const CALL_BYTES: usize = 64;
    pub const CALL_MODULE: u32 = 0;
    pub const CALL_NAME: u32 = 8;
    pub const CALL_NAME_LEN: usize = 16;
    pub const CALL_PARAMETERS: u32 = 24;
    pub const CALL_TYPES: u32 = 32;
    pub const CALL_COUNT: usize = 40;
    pub const CALL_NEW: u32 = 48;
    pub const CALL_RESULT: usize = 56;
    pub const CALL_RELEASE: usize = 57;

    pub const IMPORT_ROW_BYTES: usize = 64;
    pub const IMPORT_MOD_PTR: u32 = 0;
    pub const IMPORT_MOD_LEN: usize = 8;
    pub const IMPORT_FIELD_PTR: u32 = 16;
    pub const IMPORT_FIELD_LEN: usize = 24;
    pub const IMPORT_LANES_PTR: u32 = 32;
    pub const IMPORT_PARAM_COUNT: usize = 40;
    pub const IMPORT_RESULT_TAG: usize = 48;
    pub const IMPORT_RESERVED: usize = 49;
    pub const IMPORT_FN_PTR: u32 = 56;

    pub const RESULT_UNIT: u8 = 0;
    pub const LANE_I32: u8 = 1;
    pub const LANE_U32: u8 = 2;
    pub const LANE_I64: u8 = 3;
    pub const LANE_U64: u8 = 4;
    pub const LANE_F32: u8 = 5;
    pub const LANE_F64: u8 = 6;

    pub const CALL_SYMBOL: &str = "hirsel_core_contained_call_v3";
    pub const GUEST_EXIT_SYMBOL: &str = "hirsel_core_contained_guest_exit";
    pub const GUEST_TRAP_SYMBOL: &str = "hirsel_core_contained_guest_trap";
    pub const INVOKE_OK: u8 = 0;
    pub const INVOKE_FAILED: u8 = 1;

    #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
    #[repr(u8)]
    pub enum Lane {
        I32 = LANE_I32,
        U32 = LANE_U32,
        I64 = LANE_I64,
        U64 = LANE_U64,
        F32 = LANE_F32,
        F64 = LANE_F64,
    }

    impl Lane {
        pub const fn from_tag(tag: u8) -> Option<Self> {
            Some(match tag {
                LANE_I32 => Self::I32,
                LANE_U32 => Self::U32,
                LANE_I64 => Self::I64,
                LANE_U64 => Self::U64,
                LANE_F32 => Self::F32,
                LANE_F64 => Self::F64,
                _ => return None,
            })
        }

        pub const fn tag(self) -> u8 {
            self as u8
        }

        pub const fn name(self) -> &'static str {
            match self {
                Self::I32 => "i32",
                Self::U32 => "u32",
                Self::I64 => "i64",
                Self::U64 => "u64",
                Self::F32 => "f32",
                Self::F64 => "f64",
            }
        }

        pub const fn scalar(self) -> crate::Scalar {
            match self {
                Self::I32 => crate::Scalar::I32,
                Self::U32 => crate::Scalar::U32,
                Self::I64 => crate::Scalar::I64,
                Self::U64 => crate::Scalar::U64,
                Self::F32 => crate::Scalar::F32,
                Self::F64 => crate::Scalar::F64,
            }
        }

        pub const fn core(self) -> &'static str {
            match self {
                Self::I32 | Self::U32 => "i32",
                Self::I64 | Self::U64 => "i64",
                Self::F32 => "f32",
                Self::F64 => "f64",
            }
        }
    }

    pub const OK: u8 = 0;
    pub const RECORDED_CAUSE: u8 = 1;
    pub const TYPED_BOUNDARY_STOP: u8 = 2;

    const _: () = {
        type Module = ContainedModuleV3;
        type Call = ContainedCallV3;
        type Row = ContainedImportRowV3;
        assert!(size_of::<Module>() == MODULE_BYTES && align_of::<Module>() == 8);
        assert!(offset_of!(Module, artifact) == MODULE_ARTIFACT as usize);
        assert!(offset_of!(Module, len) == MODULE_LEN);
        assert!(offset_of!(Module, loan_area) == MODULE_LOAN_AREA as usize);
        assert!(offset_of!(Module, loan_area_len) == MODULE_LOAN_AREA_LEN);
        assert!(offset_of!(Module, operations) == MODULE_OPERATIONS as usize);
        assert!(offset_of!(Module, imports) == MODULE_IMPORTS as usize);
        assert!(offset_of!(Module, import_count) == MODULE_IMPORT_COUNT);

        assert!(size_of::<Call>() == CALL_BYTES && align_of::<Call>() == 8);
        assert!(offset_of!(Call, module) == CALL_MODULE as usize);
        assert!(offset_of!(Call, name) == CALL_NAME as usize);
        assert!(offset_of!(Call, name_len) == CALL_NAME_LEN);
        assert!(offset_of!(Call, parameters) == CALL_PARAMETERS as usize);
        assert!(offset_of!(Call, types) == CALL_TYPES as usize);
        assert!(offset_of!(Call, count) == CALL_COUNT);
        assert!(offset_of!(Call, new_kind) == CALL_NEW as usize);
        assert!(offset_of!(Call, result) == CALL_RESULT);
        assert!(offset_of!(Call, release) == CALL_RELEASE);

        assert!(size_of::<Row>() == IMPORT_ROW_BYTES && align_of::<Row>() == 8);
        assert!(offset_of!(Row, mod_ptr) == IMPORT_MOD_PTR as usize);
        assert!(offset_of!(Row, mod_len) == IMPORT_MOD_LEN);
        assert!(offset_of!(Row, field_ptr) == IMPORT_FIELD_PTR as usize);
        assert!(offset_of!(Row, field_len) == IMPORT_FIELD_LEN);
        assert!(offset_of!(Row, lanes_ptr) == IMPORT_LANES_PTR as usize);
        assert!(offset_of!(Row, param_count) == IMPORT_PARAM_COUNT);
        assert!(offset_of!(Row, result_tag) == IMPORT_RESULT_TAG);
        assert!(offset_of!(Row, reserved) == IMPORT_RESERVED);
        assert!(offset_of!(Row, fn_ptr) == IMPORT_FN_PTR as usize);

        assert!(RESULT_UNIT == 0 && LANE_I32 == 1 && LANE_U32 == 2);
        assert!(LANE_I64 == 3 && LANE_U64 == 4 && LANE_F32 == 5 && LANE_F64 == 6);
        assert!(OK == 0 && RECORDED_CAUSE == 1 && TYPED_BOUNDARY_STOP == 2);
    };
}

pub const MAIN_RESULT_KIND: i32 = 0;
pub const MAIN_RESULT_EXIT: i32 = 1;
pub const CONTEXT_EVENTS: usize = 8;
pub const CONTEXT_STEPS: usize = 16;
pub const CONTEXT_STACK_LIMIT: usize = 24;
// First 64 bytes of Context are the hot cache line.
pub const CONTEXT_MAP_FAST_SALT: usize = 32;
pub const CONTEXT_HEAP_HEADS: usize = 48;
pub const CONTEXT_EXECUTION: usize = 56;
pub const CONTEXT_LINE: usize = 64;
pub const CONTEXT_MAP_HASH_KEY: usize = 64;
pub const CONTEXT_MAP_STRONG_KEY: usize = 96;
// Outside the 64-byte hot line; layout changes require bumping the pack ABI revision.
pub const CONTEXT_SITE_OWNER: usize = 128;
pub const CONTEXT_ALLOCATION_CUSTODY: usize = 136;
/// `CONTEXT_LIMIT_FAST` stays null under `prof`, `record`, `unit-check`, `testing`, or `charge-observation`.
pub const CONTEXT_BOUND_DEPTH: usize = 144;
pub const CONTEXT_LIMIT_FAST: usize = 152;
pub const SLOT_STATE: usize = 24;
pub const LIMIT_FAST_FREE: usize = 0;
pub const SLOT_STATE_CHILDREN: usize = 0;
pub const SLOT_STATE_OWNER: usize = 8;
pub const SLOT_STATE_CAPACITY: usize = 16;
pub const SLOT_STATE_LIVE_PARENT: usize = 24;
pub const SLOT_STATE_INBOX: usize = 32;
pub const SLOT_STATE_REFS: usize = 40;
pub const SLOT_STATE_PARENT: usize = 48;
pub const SLOT_STATE_NEXT_FREE: usize = 56;
pub const SLOT_STATE_RANK: usize = 64;
pub const INBOX_REFERENCES: usize = 0;
// Unbounded runs initialize CONTEXT_STEPS to 2^62; values above STEP_SLICE mean no active bound.
pub const STEP_SLICE: i64 = 65_536;
pub const TASK_ARC_REPLAY: usize = 0;
// Nonzero when init/share/release hooks must run regardless of credit.
pub const TASK_ARC_HOOKS: usize = 1;
pub const SLOT_DOMAIN: usize = 16;
pub const DOMAIN_PENDING: usize = 0;
pub const LIMIT_AVAILABLE: usize = 0;
pub const LIMIT_OUTSTANDING: usize = 8;
pub const REGION_CURSOR: usize = 0;
pub const REGION_END: usize = 8;
pub const REGION_ENTRY: usize = 16;
pub const REGION_PAYER: usize = 24;
pub const REGION_CHARGE: usize = 32;
pub const REGION_SIZE: usize = 40;
pub const REGION_ALIGNMENT: usize = 48;
pub const REGION_OCCUPIED: usize = 56;
pub const REGION_STRIDE: usize = 64;
pub const NODE_COUNT: usize = 0;
pub const NODE_PAYLOAD: usize = 8;
pub const GRAPH_PREFIX_BYTES: usize = 40;
pub const RESOURCE_PREFIX_BYTES: usize = 8;
pub const NATIVE_PLAIN: u8 = 0;
pub const NATIVE_GRAPH: u8 = 1;
pub const NATIVE_RESOURCE: u8 = 2;
pub const NATIVE_SPLIT_BYTES: u8 = 3;
pub const NATIVE_PRIVATE_BYTES: u8 = 4;
pub const SPLIT_BYTES_PREFIX: usize = 24;
pub const FIXED_DESCRIPTOR_RECIPE: usize = 0;
pub const FIXED_DESCRIPTOR_CHARGE: usize = 8;
pub const FIXED_DESCRIPTOR_PAYLOAD_OFFSET: usize = 16;
pub const FIXED_DESCRIPTOR_BYTES: usize = 24;
pub const FIXED_POINT_BACK: usize = 0;
pub const FIXED_POINT_CURSOR: usize = 8;
pub const FIXED_POINT_A: usize = 16;
pub const FIXED_POINT_B: usize = 24;
pub const FIXED_POINT_INDEX: usize = 32;
pub const FIXED_POINT_BYTES: usize = 40;
pub const FIXED_POINT_NO_INDEX: u64 = u64::MAX;
pub const FIXED_POINT_DONE: u64 = u64::MAX;
pub const WORKLIST_HEAD: usize = 0;
pub const WORKLIST_NODE: usize = 8;
pub const WORKLIST_DESCRIPTOR: usize = 16;
pub const WORKLIST_POINT: usize = 24;
pub const WORKLIST_SITE: usize = 32;
pub const WORKLIST_FAILED: usize = 40;
pub const WORKLIST_SITE_OWNER: usize = 48;
pub const fn fixed_point(k: u64) -> usize {
    FIXED_DESCRIPTOR_BYTES + FIXED_POINT_BYTES * (k as usize - 1)
}

// CauseKind is encoded in Fail's String capacity niche (`CAUSE_KIND_START + kind`).
// cause_value borrows this exact core layout, not a translated view.
// CauseKind is Fail's String capacity niche: kind k != Fail (4) uses CAUSE_KIND_START + k.
pub const CAUSE_BYTES: usize = 32;
pub const CAUSE_MESSAGE: usize = 0;
pub const CAUSE_MESSAGE_DATA: usize = 0;
pub const CAUSE_MESSAGE_LENGTH: usize = 8;
pub const CAUSE_MESSAGE_CAPACITY: usize = 16;
pub const CAUSE_KIND: usize = CAUSE_MESSAGE_CAPACITY;
pub const CAUSE_KIND_START: u64 = 1 << 63;
pub const CAUSE_FAIL: u8 = 4;
pub const CAUSE_SITE: usize = 24;
pub const CAUSE_CELL_VALUE: usize = 0;
pub const CAUSE_CELL_NEXT: usize = 32;
pub const CAUSE_CELL_OWNER: usize = 40;
pub const fn cause_kind_word(kind: u8) -> u64 {
    CAUSE_KIND_START + kind as u64
}
pub const fn cause_kind(word: u64) -> u8 {
    if word < CAUSE_KIND_START {
        CAUSE_FAIL
    } else {
        (word - CAUSE_KIND_START) as u8
    }
}

/// Minimum old native payload bytes before reusing an owned sequence buffer.
pub const GROW_CALL_MIN_PAYLOAD_BYTES: u64 = 2048;

pub const GROW_SLAB_MAX_PAYLOAD_BYTES: u64 = 64;

pub const SPARSE_ZERO_MIN_BYTES: u64 = 32 << 10;
