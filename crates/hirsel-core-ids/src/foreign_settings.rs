//! Foreign execution policy carried in the native run's launch metadata.
#[derive(Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub default: u64,
    pub min: u64,
    pub max: u64,
}

impl Field {
    pub fn check(self, value: u64) -> Result<u64, String> {
        if (self.min..=self.max).contains(&value) {
            Ok(value)
        } else {
            Err(format!(
                "{}: supplied {value}, expected {} through {}",
                self.key, self.min, self.max
            ))
        }
    }
}

pub const FIBER_BYTES: u64 = 2 << 20;
// Keep a MiB for native frames on a guest fiber and for the helper's caller.
const NATIVE_BYTES: u64 = 1 << 20;

/// Positive native helper count, at most the signed host address limit. The host must fund every live stack, guard page and thread.
pub const WIDTH: Field = Field {
    key: "host.foreign.helper_width",
    default: 4,
    min: 1,
    max: isize::MAX as u64,
};
/// Bytes per helper stack, up to the signed host address limit. Reserve at least a MiB each for the native call and its host frames.
pub const HELPER_STACK: Field = Field {
    key: "host.foreign.helper_stack",
    default: 8388608,
    min: 2 * NATIVE_BYTES,
    max: isize::MAX as u64,
};
/// Positive guest bytes on the two MiB contained fiber. Its native frames keep at least one MiB. Exhaustion traps within the guest.
pub const WASM_STACK: Field = Field {
    key: "host.foreign.wasm_stack",
    default: 1048576,
    min: 1,
    max: FIBER_BYTES - NATIVE_BYTES,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForeignSettings {
    pub helper_width: u64,
    pub helper_stack: u64,
    pub wasm_stack: u64,
}

impl Default for ForeignSettings {
    fn default() -> Self {
        Self {
            helper_width: WIDTH.default,
            helper_stack: HELPER_STACK.default,
            wasm_stack: WASM_STACK.default,
        }
    }
}

impl ForeignSettings {
    pub fn check(self) -> Result<Self, String> {
        WIDTH.check(self.helper_width)?;
        HELPER_STACK.check(self.helper_stack)?;
        WASM_STACK.check(self.wasm_stack)?;
        Ok(self)
    }
}
