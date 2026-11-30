//! Linux samples a profiled program from outside with perf events, so the
//! runtime has no sampler of its own threads here.
use hirsel_rt_kernel::prof_sampler::Sampler;
use std::io;

#[unsafe(export_name = "hirsel_rt_prof_sampler")]
fn sampler() -> io::Result<Box<dyn Sampler>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Linux samples a profiled program with perf events",
    ))
}
