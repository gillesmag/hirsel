//! Formats shared by Hirsel's observation and profiling producers and readers.

#[cfg(test)]
hirsel_guard::install!();

pub mod outcome;

/// Build-ID-bound source remarks in Hirsel's ELF debug product.
pub const CODEGEN_REMARK_SECTION: &str = ".debug_hirsel_remarks";
/// Build-ID-bound `logical path -> content digest` map in Hirsel's debug product.
pub const SOURCE_DIGEST_SECTION: &str = ".debug_hirsel_source_digests";

pub const MAGIC: [u8; 8] = *b"HIRSOBS3";
pub const HEADER_BYTES: usize = 20;
/// One whole record, including its header. This is a stream-format limit, not
/// a transport chunk size.
pub const RECORD_BYTES: usize = 64 * 1024;
pub const PAYLOAD_BYTES: usize = RECORD_BYTES - HEADER_BYTES;

macro_rules! kinds {
    ($($(#[$doc:meta])* $name:ident = $value:expr,)*) => {
        /// Every assigned `HIRSOBS3` record kind. The runtime writes these and
        /// `hirsel prof` reads them; import refuses any other value.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u16)]
        pub enum Kind {
            $($(#[$doc])* $name = $value,)*
        }

        impl Kind {
            /// The kind a record header names, or None for an unassigned value.
            pub const fn from_wire(kind: u16) -> Option<Self> {
                $(if kind == Self::$name as u16 {
                    return Some(Self::$name);
                })*
                None
            }
        }
    };
}

kinds! {
    Task = 1,
    State = 2,
    DispatchBegin = 3,
    DispatchEnd = 4,
    Wake = 5,
    HostBegin = 6,
    HostEnd = 7,
    IoBegin = 8,
    IoCallback = 9,
    IoPending = 10,
    IoEnd = 11,
    Mapping = 12,
    /// A sampled thread's stack: its thread id, the period in nanoseconds,
    /// flags (bit 0: truncated), the interrupted PC and each return address.
    CpuSample = 13,
    /// The loaded-code frames of the sample before it (PACK-9): its thread id, then
    /// for each frame an image owns, its index in the sample's addresses, its offset
    /// in the image's text and the two words of the image's digest prefix.
    CodeFrames = 14,
    Alloc = 16,
    Peak = 17,
    BudgetScope = 18,
    ScopeStack = 19,
    MemoryMeta = 20,
    SlackMember = 21,
    ResidentSnapshot = 22,
    ResidentMember = 23,
    /// The stream's last record.
    End = u16::MAX - 1,
    /// A retired worker's dropped-record and memory-attempt counts.
    Loss = u16::MAX,
}

/// Bytes after the header for a record with `words` u64s and `bytes` bytes,
/// when the record fits the stream format.
pub fn payload_bytes(words: usize, bytes: usize) -> Option<usize> {
    words
        .checked_mul(8)?
        .checked_add(bytes)
        .filter(|&size| size <= PAYLOAD_BYTES)
}
