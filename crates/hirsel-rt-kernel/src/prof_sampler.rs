//! The host's sampler of this process's running threads, for CPU profiles.
use std::io;

/// One stack a host sampler walked: the interrupted PC, then each return
/// address, in a buffer reused across samples so that no walk allocates.
pub struct Stack {
    pub tid: u64,
    /// The chain was longer than [`Stack::DEPTH`].
    pub truncated: bool,
    pub len: usize,
    pub pcs: [u64; Stack::DEPTH],
}

impl Stack {
    pub const DEPTH: usize = 256;
}

pub trait Sampler {
    /// Walk every other running thread once and pass each stack to `emit`
    /// after its thread resumed.
    fn round(&mut self, stack: &mut Stack, emit: &mut dyn FnMut(&Stack));
}

unsafe extern "Rust" {
    /// The host's sampler, or why this host has none.
    #[link_name = "hirsel_rt_prof_sampler"]
    pub safe fn sampler() -> io::Result<Box<dyn Sampler>>;
}
