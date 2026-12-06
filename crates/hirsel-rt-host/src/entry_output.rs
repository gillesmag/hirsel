//! Dedicated startup for a checked standalone entry with only Args and output streams.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{Entry, Metadata, OsConfig, View, launch, launch_options, run_with_sources_and_probe};
use hirsel_rt_kernel::abi_sites::SourceTable;

/// # Safety
/// The native linker proves the image has only Args and output streams, no Place
/// or foreign launch, and no digest reader. Tables stay pinned through the run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_output_streams(
    input: &OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
) -> u8 {
    #[cfg(feature = "prof")]
    let _profile = hirsel_rt_kernel::prof::Run::start();
    // A test harness can install a launch observer which reads all metadata.
    const OUTPUT_ONLY: bool = !cfg!(feature = "testing");
    // SAFETY: the generated entry supplies the immutable configuration and views.
    unsafe {
        run_with_sources_and_probe::<OUTPUT_ONLY>(
            input,
            names,
            sources,
            entry,
            |_, _| Err(std::io::Error::from(std::io::ErrorKind::Unsupported)),
            Metadata::source,
            |views| launch_options::parse::<OUTPUT_ONLY>(views, input),
            |config, entry| launch(config, entry),
        )
    }
}
