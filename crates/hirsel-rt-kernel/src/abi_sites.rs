#[repr(C)]
pub struct SourceView {
    pub offset: usize,
    pub len: usize,
}

#[repr(C)]
pub struct SourceFile {
    pub path: SourceView,
    pub source: SourceView,
    /// The file's first site word, including any unbound ordinals; rows ascend.
    pub start: u64,
    pub digest: [u8; 32],
}
#[repr(C)]
pub struct SourceTable {
    pub files: *const SourceFile,
    pub files_len: usize,
}
