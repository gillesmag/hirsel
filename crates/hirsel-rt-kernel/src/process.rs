#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct View {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MainResult {
    /// 0 Ok, 1 Error(E) for E != Exit, 2 Error(Exit).
    pub kind: u8,
    pub exit: u8,
    /// PROG-3: the text of `e` for kind 1, a host block from
    /// `hirsel_core_main_error` that the run prints and frees; null when absent.
    pub text: *mut u8,
    pub text_len: usize,
}
impl Default for MainResult {
    fn default() -> Self {
        Self {
            kind: 0,
            exit: 0,
            text: std::ptr::null_mut(),
            text_len: 0,
        }
    }
}
